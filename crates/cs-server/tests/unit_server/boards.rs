//! The order of sale board replies (specs/32 MSG-165) on the running server.

use cs_bot::proto::{
    InventoryReason, SaleBoardQuery, SaleBoardRegister, SaleBoardRemove, SaleBoardTrade, SaleKind, TradePhase,
};

use super::*;

fn board_content() -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n\
             [parts]\nvalues = ['looks', 'items', 'boards']\n",
        )
        .file(
            "profile/boards.toml",
            "[sale_board]\nenabled = true\nprice_max = 50\nfees.sell = 7\ntrade_fee = 9\n",
        )
        .file("profile/world/boards.toml", "[sale_board]\nanywhere = true\n")
        .file("profile/items.toml", "[trade]\nask_interval = 0.0\n")
        .rules(
            "return {
                regen = function() return {hp = 0, mp = 0} end,
                sale_board_allowed = function(c, request) return c.name ~= 'Limited' or request == 'query' end,
            }",
        )
        .templates("[[row]]\nid = 1\nkind = 'npc'\n")
        .combat("[[row]]\nid = 1\nmenu = 1\n")
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid = 1\nchoices = [{control = 'sell', action = 'sale_board', arg = 1}]\n",
        )
        .zone("[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n")
}

/// The sale board messages in `seen`, in order.
fn board_kinds(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Fee => {
                Some(format!("fee {:?}", update.money))
            }
            ServerMessage::SaleBoardList(list) => Some(format!("list {}", list.open)),
            ServerMessage::TradeState(state) => Some(format!("trade {:?}", state.state)),
            ServerMessage::TradeAsked(_) => Some("asked".to_owned()),
            ServerMessage::NpcWindowClose(close) => Some(format!("close {:?}", close.window)),
            ServerMessage::ItemResult(result) => Some(format!("result {} {:?}", result.seq, result.code)),
            _ => None,
        })
        .collect()
}

async fn through_result(bot: &mut Bot, seq: u16) -> Vec<String> {
    board_kinds(
        &until(
            bot,
            |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
        )
        .await,
    )
}

/// MSG-165: a query, a registration and a removal send (for a registration the fee's
/// `InventoryUpdate { fee }`, then) `SaleBoardList`, then `ItemResult { ok }`; a refusal only the
/// result. A trade request sends the fee's update, `TradeState { waiting }` to the asker and
/// `TradeAsked` to the post's owner, then the asker's result. The menu action opens the board
/// with `SaleBoardList { open, npc }` alone. Boards are not pushed to other players.
#[tokio::test]
async fn msg_165_sale_board_replies_keep_their_order_and_refusals_send_only_the_result() {
    const SELL: SaleKind = SaleKind::Sell;
    let _timed = Timed::start("msg_165");
    let world = World::start(board_content()).await;
    let owner_id = world.player(Seed::new("Owner").money(100)).await;
    let buyer_id = world.player(Seed::new("Buyer").at(7.0, 4.0).money(50)).await;
    let limited_id = world.player(Seed::new("Limited").at(8.0, 4.0).money(50)).await;
    let (mut owner, owner_entity, entry) = world.join("Owner", owner_id).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let (mut buyer, buyer_entity, _) = world.join("Buyer", buyer_id).await;
    let (mut limited, _, _) = world.join("Limited", limited_id).await;

    // Query: the page, then the result.
    owner
        .sale_board_query(SaleBoardQuery {
            seq: 1,
            kind: SELL,
            page: 0,
            open: true,
        })
        .unwrap();
    assert_eq!(through_result(&mut owner, 1).await, ["list true", "result 1 Ok"]);
    // Registering: the fee, the page, the result.
    let register = |bot: &Bot, seq, price| {
        bot.sale_board_register(SaleBoardRegister {
            seq,
            kind: SELL,
            title: "Ration".to_owned(),
            memo: String::new(),
            price,
        })
        .unwrap();
    };
    register(&owner, 2, 50);
    assert_eq!(
        through_result(&mut owner, 2).await,
        ["fee Some(93)", "list false", "result 2 Ok"]
    );
    // Refusals: the result alone.
    register(&limited, 1, 10);
    assert_eq!(through_result(&mut limited, 1).await, ["result 1 NotAllowed"]);
    register(&owner, 3, 51);
    assert_eq!(through_result(&mut owner, 3).await, ["result 3 NotAllowed"]);
    // The buyer was not sent the owner's board changes.
    let seen = zone_barrier(&mut buyer, buyer_entity).await;
    assert!(board_kinds(&seen).is_empty(), "{seen:?}");

    // The buyer's page names the post.
    buyer
        .sale_board_query(SaleBoardQuery {
            seq: 1,
            kind: SELL,
            page: 0,
            open: true,
        })
        .unwrap();
    let page = message(&mut buyer, |message| match message {
        ServerMessage::SaleBoardList(list) => Some(list),
        _ => None,
    })
    .await;
    let post = page.posts[0].post;
    assert_eq!(through_result(&mut buyer, 1).await, ["result 1 Ok"]);
    // A trade at the wrong fee: the result alone.
    let trade = |bot: &Bot, seq, fee| {
        bot.sale_board_trade(SaleBoardTrade {
            seq,
            kind: SELL,
            post,
            fee,
        })
        .unwrap();
    };
    trade(&buyer, 2, 8);
    assert_eq!(through_result(&mut buyer, 2).await, ["result 2 PriceChanged"]);
    // The trade: the fee, waiting, then the result; the owner is asked.
    trade(&buyer, 3, 9);
    assert_eq!(
        through_result(&mut buyer, 3).await,
        ["fee Some(41)", "trade Waiting", "result 3 Ok"]
    );
    let asked = message(&mut owner, |message| match message {
        ServerMessage::TradeAsked(asked) => Some(asked),
        _ => None,
    })
    .await;
    assert_eq!(asked.from, buyer_entity);
    owner.answer_trade(false).unwrap();
    for bot in [&mut buyer, &mut owner] {
        let state = message(bot, |message| match message {
            ServerMessage::TradeState(state) => Some(state.state),
            _ => None,
        })
        .await;
        assert_eq!(state, TradePhase::None);
    }

    // Removing: the page, then the result; removing it again: the result alone.
    let remove = |bot: &Bot, seq| {
        bot.sale_board_remove(SaleBoardRemove {
            seq,
            kind: SELL,
            post,
        })
        .unwrap();
    };
    remove(&owner, 4);
    assert_eq!(through_result(&mut owner, 4).await, ["list false", "result 4 Ok"]);
    remove(&owner, 5);
    assert_eq!(through_result(&mut owner, 5).await, ["result 5 Stale"]);

    // The menu action: the opened board alone, naming the NPC.
    owner.interact(npc).unwrap();
    message(&mut owner, |message| match message {
        ServerMessage::NpcMenu(menu) if menu.npc == npc => Some(()),
        _ => None,
    })
    .await;
    owner.npc_menu_choice(npc, 1, 0).unwrap();
    let opened = message(&mut owner, |message| match message {
        ServerMessage::SaleBoardList(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!((opened.open, opened.npc), (true, Some(npc)));
    let seen = zone_barrier(&mut owner, owner_entity).await;
    assert!(board_kinds(&seen).is_empty(), "{seen:?}");
    drop((owner, buyer, limited));
    world.end().await;
}

/// MSG-164: a dead character's `SaleBoardQuery`, `SaleBoardRegister` and `SaleBoardRemove` are
/// handled as usual (the fee for a registration, the page, then `ok`); its `SaleBoardTrade` is
/// answered `ItemResult { dead }` alone (ISV-074): no fee is taken and the post's owner is not
/// asked.
#[tokio::test]
async fn msg_164_a_dead_characters_board_requests_are_handled_and_its_trade_is_dead() {
    const SELL: SaleKind = SaleKind::Sell;
    let _timed = Timed::start("msg_164_board");
    let world = World::start(board_content()).await;
    let owner_id = world.player(Seed::new("Owner").money(100)).await;
    let fallen_id = world.player(Seed::new("Fallen").at(7.0, 4.0).money(50)).await;
    let (mut owner, owner_entity, _) = world.join("Owner", owner_id).await;
    let (mut fallen, fallen_entity, _) = world.join("Fallen", fallen_id).await;
    let register = |bot: &Bot, seq, title: &str| {
        bot.sale_board_register(SaleBoardRegister {
            seq,
            kind: SELL,
            title: title.to_owned(),
            memo: String::new(),
            price: 20,
        })
        .unwrap();
    };
    register(&owner, 1, "Ration");
    assert_eq!(
        through_result(&mut owner, 1).await,
        ["fee Some(93)", "list false", "result 1 Ok"]
    );
    // The zone answers the kill once the character is dead.
    world.zone(CombatTestCommand::Kill(fallen_entity)).await;

    fallen
        .sale_board_query(SaleBoardQuery {
            seq: 1,
            kind: SELL,
            page: 0,
            open: true,
        })
        .unwrap();
    assert_eq!(through_result(&mut fallen, 1).await, ["list true", "result 1 Ok"]);
    register(&fallen, 2, "Herbs");
    let seen = until(
        &mut fallen,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 2),
    )
    .await;
    let kinds = board_kinds(&seen);
    assert!(
        kinds.len() == 3 && kinds[0].starts_with("fee Some(") && kinds[1..] == ["list false", "result 2 Ok"],
        "{kinds:?}"
    );
    let posts = seen
        .iter()
        .find_map(|message| match message {
            ServerMessage::SaleBoardList(list) => Some(list.posts.clone()),
            _ => None,
        })
        .unwrap();
    let post_of = |name: &str| posts.iter().find(|post| post.name == name).unwrap().post;
    fallen
        .sale_board_remove(SaleBoardRemove {
            seq: 3,
            kind: SELL,
            post: post_of("Fallen"),
        })
        .unwrap();
    assert_eq!(
        through_result(&mut fallen, 3).await,
        ["list false", "result 3 Ok"]
    );
    fallen
        .sale_board_trade(SaleBoardTrade {
            seq: 4,
            kind: SELL,
            post: post_of("Owner"),
            fee: 9,
        })
        .unwrap();
    assert_eq!(through_result(&mut fallen, 4).await, ["result 4 Dead"]);
    // The owner is not asked, and nothing more reaches the dead character.
    let seen = zone_barrier(&mut owner, owner_entity).await;
    assert!(board_kinds(&seen).is_empty(), "{seen:?}");
    let seen = session_barrier(&mut fallen).await;
    assert!(board_kinds(&seen).is_empty(), "{seen:?}");
    drop((owner, fallen));
    world.end().await;
}

/// MSG-162 (T-MSG-78's order): board requests and item requests share one `seq` space, which
/// wraps, and one arrival order: each request gets exactly one `ItemResult` carrying its seq, in
/// the order sent, after its updates (a registration's fee and page, a query's or a removal's
/// page), whether it succeeds or is refused.
#[tokio::test]
async fn msg_162_board_and_item_requests_share_one_seq_space_and_arrival_order() {
    use cs_bot::proto::{ClientMessage, ItemMove, Pos};
    let _timed = Timed::start("msg_162");
    let world = World::start(board_content()).await;
    let owner_id = world.player(Seed::new("Owner").money(100)).await;
    let (mut owner, _, _) = world.join("Owner", owner_id).await;
    let query = |seq, kind, page| {
        ClientMessage::SaleBoardQuery(SaleBoardQuery {
            seq,
            kind,
            page,
            open: false,
        })
    };
    let remove = |seq, post| {
        ClientMessage::SaleBoardRemove(SaleBoardRemove {
            seq,
            kind: SaleKind::Sell,
            post,
        })
    };
    // A move of a serial the character does not hold: the items range's `stale`.
    let stale_move = |seq| {
        ClientMessage::ItemMove(ItemMove {
            seq,
            from: Pos { area: 1, index: 0 },
            to: Pos { area: 1, index: 2 },
            serial: 999,
            count: 0,
        })
    };
    let requests = [
        query(65533, SaleKind::Sell, 0),
        stale_move(65534),
        ClientMessage::SaleBoardRegister(SaleBoardRegister {
            seq: 65535,
            kind: SaleKind::Sell,
            title: "Ration".to_owned(),
            memo: String::new(),
            price: 10,
        }),
        stale_move(0),
        remove(1, 1),
        remove(2, 1),
        ClientMessage::SaleBoardTrade(SaleBoardTrade {
            seq: 3,
            kind: SaleKind::Sell,
            post: 999,
            fee: 9,
        }),
        query(4, SaleKind::Buy, 7),
        stale_move(5),
    ];
    for request in requests {
        owner.send(request).unwrap();
    }
    let mut seen = until(
        &mut owner,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 5),
    )
    .await;
    seen.extend(session_barrier(&mut owner).await);
    assert_eq!(
        board_kinds(&seen),
        [
            "list false",
            "result 65533 Ok",
            "result 65534 Stale",
            "fee Some(93)",
            "list false",
            "result 65535 Ok",
            "result 0 Stale",
            "list false",
            "result 1 Ok",
            "result 2 Stale",
            "result 3 Stale",
            "list false",
            "result 4 Ok",
            "result 5 Stale",
        ]
    );
    drop(owner);
    world.end().await;
}
