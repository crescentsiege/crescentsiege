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

/// The sale board, NPC window, trade, dialogue and scene messages among `seen`, in order.
fn captured(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::InventoryUpdate(update) => {
                Some(format!("update {:?} {:?}", update.reason, update.money))
            }
            ServerMessage::SaleBoardList(list) => Some(format!(
                "list open={} page={}/{} npc={}",
                list.open,
                list.page,
                list.pages,
                list.npc.is_some()
            )),
            ServerMessage::TradeState(state) => Some(format!("trade {:?}", state.state)),
            ServerMessage::TradeAsked(_) => Some("asked".to_owned()),
            ServerMessage::NpcMenu(_) => Some("menu".to_owned()),
            ServerMessage::NpcWindowClose(close) => {
                Some(format!("close {:?} {:?}", close.window, close.code))
            }
            ServerMessage::NpcDialog(dialog) => Some(format!("dialog {}", dialog.text)),
            ServerMessage::StoryScene(scene) => Some(format!("scene {}", scene.scene)),
            ServerMessage::ItemResult(result) => Some(format!("result {} {:?}", result.seq, result.code)),
            _ => None,
        })
        .collect()
}

/// What `request` (carrying `seq`) brought `bot`: [`captured`] through its `ItemResult` and up
/// to a zone round trip after it, everything before it read first.
async fn exchange(
    bot: &mut Bot,
    entity: EntityId,
    request: cs_bot::proto::ClientMessage,
    seq: u16,
) -> Vec<String> {
    zone_barrier(bot, entity).await;
    bot.send(request).unwrap();
    let mut seen = until(
        bot,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await;
    seen.extend(zone_barrier(bot, entity).await);
    captured(&seen)
}

fn query(seq: u16, page: u16, open: bool) -> cs_bot::proto::ClientMessage {
    cs_bot::proto::ClientMessage::SaleBoardQuery(SaleBoardQuery {
        seq,
        kind: SaleKind::Sell,
        page,
        open,
    })
}

fn register(seq: u16, title: &str, memo: &str, price: u64) -> cs_bot::proto::ClientMessage {
    cs_bot::proto::ClientMessage::SaleBoardRegister(SaleBoardRegister {
        seq,
        kind: SaleKind::Sell,
        title: title.to_owned(),
        memo: memo.to_owned(),
        price,
    })
}

fn remove(seq: u16, post: u32) -> cs_bot::proto::ClientMessage {
    cs_bot::proto::ClientMessage::SaleBoardRemove(SaleBoardRemove {
        seq,
        kind: SaleKind::Sell,
        post,
    })
}

fn trade(seq: u16, post: u32, fee: u64) -> cs_bot::proto::ClientMessage {
    cs_bot::proto::ClientMessage::SaleBoardTrade(SaleBoardTrade {
        seq,
        kind: SaleKind::Sell,
        post,
        fee,
    })
}

/// The posts of the sell board's first page, as `bot` is sent them.
async fn first_page(bot: &mut Bot, entity: EntityId, seq: u16) -> Vec<cs_bot::proto::SalePost> {
    zone_barrier(bot, entity).await;
    bot.send(query(seq, 0, false)).unwrap();
    let list = message(bot, |message| match message {
        ServerMessage::SaleBoardList(list) => Some(list),
        _ => None,
    })
    .await;
    message(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(()),
        _ => None,
    })
    .await;
    list.posts
}

/// T-MSG-77 (MSG-160, MSG-163), the server's half (the wire half is
/// `cs-proto/tests/m13_messages.rs::t_msg_77_…`): each request of the boards range sent at
/// character selection closes the connection; one with an unknown `SaleKind` in the world closes
/// it; a `SaleBoardList` with `pages` 0 or `page` ≥ `pages` closes a client's connection; a price
/// above `sale_board.price_max`, a title and memo longer than the profile's limits (cut), a
/// page beyond the last (answered with the last), a post that does not exist (`stale`) and a fee
/// that differs from the profile's (`price_changed`) do not, and are answered by code.
#[tokio::test]
async fn t_msg_77_board_requests_close_in_a_wrong_state_or_with_an_unknown_kind_and_contextual_values_are_answered_by_code()
 {
    use crate::wire::{each_closes, each_closes_before_the_world, patched};
    use cs_bot::proto::DisconnectReason;
    let _timed = Timed::start("t_msg_77");
    let world = World::start(board_content()).await;
    let requests = || {
        vec![
            query(1, 0, true),
            register(1, "Ration", "", 10),
            remove(1, 1),
            trade(1, 1, 9),
        ]
    };
    each_closes_before_the_world(&world, "Early", requests()).await;
    // Byte 2 of each request is its kind: 2 is the first value `SaleKind` lacks.
    let mut frames: Vec<_> = requests().iter().map(|request| patched(request, 2, 2)).collect();
    frames.push(patched(&requests()[1], 2, u8::MAX));
    each_closes(&world, "Unknown", &frames).await;

    // A client closes its connection on a `SaleBoardList` it cannot hold; it keeps one it can.
    let valid = ServerMessage::SaleBoardList(cs_bot::proto::SaleBoardList {
        kind: SaleKind::Sell,
        page: 1,
        pages: 2,
        total: 0,
        posts: Vec::new(),
        open: false,
        npc: None,
    });
    let body = valid.encode(0).unwrap();
    let mut no_pages = body.clone();
    no_pages[3..5].copy_from_slice(&0u16.to_le_bytes());
    let mut past_the_end = body.clone();
    past_the_end[1..3].copy_from_slice(&2u16.to_le_bytes());
    for (bytes, kept) in [(body, true), (no_pages, false), (past_the_end, false)] {
        let (client, mut server) = tokio::io::duplex(4096);
        let peer = world.server().world_addr(WORLD).unwrap();
        let mut bot = Bot::from_connection(
            cs_net::testing::client_over(client, cs_net::ConnectionConfig::default(), peer).unwrap(),
        );
        let frame = cs_bot::proto::FrameWriter::new(cs_bot::proto::Direction::ServerToClient, 4096)
            .write(valid.id(), &bytes)
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut server, &frame)
            .await
            .unwrap();
        if kept {
            assert_eq!(timeout(WATCHDOG, bot.recv()).await.unwrap().unwrap(), valid);
        } else {
            assert_eq!(closed(&mut bot).await, DisconnectReason::ProtocolError);
        }
    }

    // In bounds but refused or adjusted: answered by code, the connection stays open.
    let owner_id = world.player(Seed::new("Owner").money(100)).await;
    let seller_id = world.player(Seed::new("Seller").at(7.0, 4.0).money(100)).await;
    let (mut owner, owner_entity, _) = world.join("Owner", owner_id).await;
    let (mut seller, seller_entity, _) = world.join("Seller", seller_id).await;
    assert_eq!(
        exchange(&mut owner, owner_entity, register(1, "Ration", "", 51), 1).await,
        ["result 1 NotAllowed"]
    );
    let title = "é".repeat(32);
    let memo = "m".repeat(128);
    assert_eq!(
        exchange(&mut owner, owner_entity, register(2, &title, &memo, 50), 2).await,
        [
            "update Fee Some(93)",
            "list open=false page=0/1 npc=false",
            "result 2 Ok"
        ]
    );
    let posts = first_page(&mut seller, seller_entity, 1).await;
    // `sale_board.title_max` 20 and `memo_max` 40 bytes, cut at a character boundary.
    assert_eq!(
        (posts[0].title.as_str(), posts[0].memo.as_str()),
        ("é".repeat(10).as_str(), "m".repeat(40).as_str())
    );
    let post = posts[0].post;
    assert_eq!(
        exchange(&mut seller, seller_entity, query(2, 7, false), 2).await,
        ["list open=false page=0/1 npc=false", "result 2 Ok"]
    );
    assert_eq!(
        exchange(&mut seller, seller_entity, remove(3, post + 1000), 3).await,
        ["result 3 Stale"]
    );
    assert_eq!(
        exchange(&mut seller, seller_entity, trade(4, post, 8), 4).await,
        ["result 4 PriceChanged"]
    );
    assert_eq!(
        exchange(&mut seller, seller_entity, trade(5, post, u64::MAX), 5).await,
        ["result 5 PriceChanged"]
    );
    drop((owner, seller));
    world.end().await;
}

/// T-MSG-79 (MSG-164): a dead character's `SaleBoardQuery`, `SaleBoardRegister` and
/// `SaleBoardRemove` are handled as for a living one; its `SaleBoardTrade` gets
/// `ItemResult { dead }` alone (no fee, the owner not asked); a `story_scene` action for a dead
/// character sends it nothing. A dead character's run is its quest abandon's `abandon_event`
/// (NQS-007): its scene for the character alone reaches no one, its scene for the zone the
/// living players there; a living character's zone scene skips the dead one.
#[tokio::test]
async fn t_msg_79_a_dead_characters_board_requests_are_handled_its_trade_is_dead_and_scenes_skip_it() {
    use cs_bot::proto::{QuestAction, QuestCode, QuestRequest, QuestUpdateReason};
    use cs_pack_core::{AssetKind, Role as AssetRole};
    let _timed = Timed::start("t_msg_79");
    let events = "format = 1
[[event]]
id = 2
do = [{op = 'story_scene', scene = 8, to = 'zone'}]
[[event]]
id = 3
do = [
  {op = 'story_scene', scene = 9},
  {op = 'story_scene', scene = 10, to = 'zone'},
  {op = 'set_var', name = 'left', value = 1},
]
";
    let strings = cs_formats::strings::parse_source("en", "test", b"test.quest = 'quest'\n").unwrap();
    let content = board_content()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n\
             [parts]\nvalues = ['looks', 'items', 'boards', 'quests_party']\n",
        )
        .file("tables/quests.toml", "[[row]]\nid = 61\ntitle = 'test.quest'\n")
        .file(
            "tables/quest_steps.toml",
            "[[row]]\nquest = 61\nstep = 1\nvariant = 0\n",
        )
        .file(
            "tables/quest_scripts.toml",
            "[[row]]\nquest = 61\nabandon_event = 3\n",
        )
        .file("events/global.csevt", events)
        .asset(
            "strings/en/test.csstr",
            AssetKind::Strings,
            AssetRole::Client,
            cs_formats::strings::write(&strings).unwrap(),
        );
    let world = World::start(content).await;
    let owner_id = world
        .player(Seed::new("Owner").money(100).gm(GmLevel::Administrator))
        .await;
    let fallen_id = world.player(Seed::new("Fallen").at(7.0, 4.0).money(50)).await;
    let watcher_id = world.player(Seed::new("Watcher").at(8.0, 4.0)).await;
    let mut state = world.saved(fallen_id).await;
    state.events.quests.insert(
        61,
        cs_storage::QuestRecord {
            status: cs_storage::QuestStatus::Active,
            step: 1,
            variant: 0,
            counters: [0; 4],
            completions: 0,
            started_at: None,
            completed_at: None,
        },
    );
    world
        .storage()
        .save_character_state(fallen_id, state)
        .unwrap()
        .await
        .unwrap();
    let (mut owner, owner_entity, _) = world.join("Owner", owner_id).await;
    let (mut fallen, fallen_entity, _) = world.join("Fallen", fallen_id).await;
    let (mut watcher, watcher_entity, _) = world.join("Watcher", watcher_id).await;
    assert_eq!(
        exchange(&mut owner, owner_entity, register(1, "Ration", "", 20), 1).await,
        [
            "update Fee Some(93)",
            "list open=false page=0/1 npc=false",
            "result 1 Ok"
        ]
    );
    let owners_post = first_page(&mut owner, owner_entity, 2).await[0].post;
    world.zone(CombatTestCommand::Kill(fallen_entity)).await;

    // A dead character's zone round trips are dropped (WLD-032): read its replies directly.
    let dead_exchange = async |bot: &mut Bot, request: cs_bot::proto::ClientMessage, seq: u16| {
        bot.send(request).unwrap();
        let mut seen = until(
            bot,
            |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
        )
        .await;
        seen.extend(session_barrier(bot).await);
        captured(&seen)
    };
    session_barrier(&mut fallen).await;
    assert_eq!(
        dead_exchange(&mut fallen, query(1, 0, true), 1).await,
        ["list open=true page=0/1 npc=false", "result 1 Ok"]
    );
    assert_eq!(
        dead_exchange(&mut fallen, register(2, "Herbs", "", 10), 2).await,
        [
            "update Fee Some(43)",
            "list open=false page=0/1 npc=false",
            "result 2 Ok"
        ]
    );
    let posts = first_page(&mut owner, owner_entity, 3).await;
    let fallens_post = posts.iter().find(|post| post.name == "Fallen").unwrap().post;
    assert_eq!(
        dead_exchange(&mut fallen, remove(3, fallens_post), 3).await,
        ["list open=false page=0/1 npc=false", "result 3 Ok"]
    );
    assert_eq!(
        dead_exchange(&mut fallen, trade(4, owners_post, 9), 4).await,
        ["result 4 Dead"]
    );
    assert_eq!(world.saved(fallen_id).await.money, 43);
    let seen = zone_barrier(&mut owner, owner_entity).await;
    assert!(captured(&seen).is_empty(), "{seen:?}");

    // What each player was sent since the last look: the owner's and the watcher's by a zone
    // round trip, the dead character's by a session one after a zone tick.
    let scenes = async |world: &World, owner: &mut Bot, watcher: &mut Bot, fallen: &mut Bot| {
        let mine = zone_barrier(owner, owner_entity).await;
        let theirs = zone_barrier(watcher, watcher_entity).await;
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        let dead = session_barrier(fallen).await;
        [captured(&mine), captured(&theirs), captured(&dead)]
    };
    // The dead character abandons its quest: the abandon event's own scene goes to no one, its
    // zone scene to the living.
    fallen
        .quest_request(QuestRequest {
            seq: 5,
            action: QuestAction::Abandon,
            quest: 61,
            npc: None,
            pick: None,
        })
        .unwrap();
    let mut seen = until(
        &mut fallen,
        |message| matches!(message, ServerMessage::QuestResult(result) if result.seq == Some(5)),
    )
    .await;
    let Some(ServerMessage::QuestResult(result)) = seen.pop() else {
        unreachable!()
    };
    assert_eq!(result.code, QuestCode::Ok);
    assert!(
        seen.iter().any(|message| matches!(message, ServerMessage::QuestUpdate(update) if update.reason == QuestUpdateReason::Abandon))
    );
    assert!(captured(&seen).is_empty(), "{seen:?}");
    assert_eq!(world.saved(fallen_id).await.events.vars["left"], 1);
    let no_scene = Vec::<String>::new();
    assert_eq!(
        scenes(&world, &mut owner, &mut watcher, &mut fallen).await,
        [
            vec!["scene 10".to_owned()],
            vec!["scene 10".to_owned()],
            no_scene.clone()
        ]
    );
    // A living character's zone scene skips the dead one.
    owner.gm_command("event 2").unwrap();
    let ran = until(&mut owner, |message| {
        matches!(message, ServerMessage::GmResult(_))
    })
    .await;
    let [mine, theirs, dead] = scenes(&world, &mut owner, &mut watcher, &mut fallen).await;
    assert_eq!(
        [[captured(&ran), mine].concat(), theirs, dead],
        [vec!["scene 8".to_owned()], vec!["scene 8".to_owned()], no_scene]
    );
    drop((owner, fallen, watcher));
    world.end().await;
}

/// [`board_content`] with board sessions required (`sale_board.anywhere` false), a rule that
/// refuses every board request of `Barred`, and a second NPC (template 2, at (4, 0, 4)) whose
/// talk runs event 1: a money gift, a line of dialogue, then story scene 7.
fn session_board_content() -> Content {
    use cs_pack_core::{AssetKind, Role as AssetRole};
    let events = "format = 1
[[event]]
id = 1
do = [
  {op = 'give_money', amount = 19},
  {op = 'say', text = 'test.answer'},
  {op = 'story_scene', scene = 7},
]
";
    let strings = cs_formats::strings::parse_source("en", "test", b"test.answer = 'answer'\n").unwrap();
    board_content()
        .file("profile/world/boards.toml", "[sale_board]\nanywhere = false\n")
        .rules(
            "return {
                regen = function() return {hp = 0, mp = 0} end,
                sale_board_allowed = function(c, request) return c.name ~= 'Barred' end,
            }",
        )
        .templates(
            "[[row]]\nid = 1\nkind = 'npc'\n[[row]]\nid = 2\nkind = 'npc'\nnation = 2\nrun_speed = 0.0\n",
        )
        .combat(
            "[[row]]\nid = 1\nmenu = 1\n\
             [[row]]\nid = 2\naggression = 'peaceful'\nsearch_range = 0.0\ntalk = 'event'\ntalk_arg = 1\n",
        )
        .zone(
            "[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n\
             [[spawn]]\ntemplate = 2\nposition = [4.0, 0.0, 4.0]\nheading = 0.0\n",
        )
        .file("events/global.csevt", events)
        .asset(
            "strings/en/test.csstr",
            AssetKind::Strings,
            AssetRole::Client,
            cs_formats::strings::write(&strings).unwrap(),
        )
}

/// Opens the sell board through `npc`'s menu: the messages after the menu, up to a zone round
/// trip after the opened list.
async fn open_board(bot: &mut Bot, entity: EntityId, npc: EntityId) -> Vec<String> {
    zone_barrier(bot, entity).await;
    bot.interact(npc).unwrap();
    message(bot, |message| match message {
        ServerMessage::NpcMenu(menu) if menu.npc == npc => Some(()),
        _ => None,
    })
    .await;
    bot.npc_menu_choice(npc, 1, 0).unwrap();
    let mut seen = until(
        bot,
        |message| matches!(message, ServerMessage::SaleBoardList(list) if list.npc == Some(npc)),
    )
    .await;
    seen.extend(zone_barrier(bot, entity).await);
    captured(&seen)
}

/// T-MSG-80 (MSG-165, MSG-166): the captured orders. The menu action opens the board with
/// `SaleBoardList { open: true, npc }` alone; a query sends the page then `ItemResult { ok }`; a
/// registration the fee's `InventoryUpdate { fee }`, the page, then the result; a removal the
/// page then the result; a remote trade the fee, `TradeState { waiting }`, then the result to
/// the asker and, to an owner whose board window is open (BLS-006, Q-1675: not `busy`), the
/// board's `NpcWindowClose` then `TradeState { asked }` and `TradeAsked`; an owner in another NPC
/// session is `busy`; every refusal only its `ItemResult`, and a failed
/// session check `NpcWindowClose { npc, sale_board, code }` before it. A run's `StoryScene`
/// follows its other messages, in its order, after its commit, and is not sent again after a
/// zone change.
#[tokio::test]
async fn t_msg_80_board_and_scene_message_orders_match_the_notes() {
    let _timed = Timed::start("t_msg_80");
    let world = World::start(session_board_content()).await;
    let owner_id = world.player(Seed::new("Owner").money(100)).await;
    let buyer_id = world.player(Seed::new("Buyer").at(7.0, 4.0).money(50)).await;
    let pauper_id = world
        .player(Seed::new("Pauper").at(5.0, 4.0).money(3).gm(GmLevel::GameMaster))
        .await;
    let barred_id = world.player(Seed::new("Barred").at(6.0, 6.0).money(50)).await;
    let (mut owner, owner_entity, entry) = world.join("Owner", owner_id).await;
    let board = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let talker = entry.npcs().find(|npc| npc.template == 2).unwrap().id;
    let (mut buyer, buyer_entity, _) = world.join("Buyer", buyer_id).await;
    let (mut pauper, pauper_entity, _) = world.join("Pauper", pauper_id).await;
    let (mut barred, barred_entity, _) = world.join("Barred", barred_id).await;
    let opened = ["list open=true page=0/1 npc=true"];

    // Without a board session every request is refused alone.
    assert_eq!(
        exchange(&mut owner, owner_entity, query(1, 0, true), 1).await,
        ["result 1 NotAllowed"]
    );
    // The menu opening, then a query, a registration and its refusals.
    assert_eq!(open_board(&mut owner, owner_entity, board).await, opened);
    assert_eq!(
        exchange(&mut owner, owner_entity, query(2, 0, true), 2).await,
        ["list open=true page=0/1 npc=true", "result 2 Ok"]
    );
    assert_eq!(
        exchange(&mut owner, owner_entity, register(3, "Ration", "", 20), 3).await,
        [
            "update Fee Some(93)",
            "list open=false page=0/1 npc=true",
            "result 3 Ok"
        ]
    );
    assert_eq!(
        exchange(&mut owner, owner_entity, register(4, "Ration", "", 51), 4).await,
        ["result 4 NotAllowed"]
    );
    assert_eq!(open_board(&mut pauper, pauper_entity, board).await, opened);
    assert_eq!(
        exchange(&mut pauper, pauper_entity, register(1, "Scraps", "", 1), 1).await,
        ["result 1 NotEnoughMoney"]
    );
    assert_eq!(open_board(&mut barred, barred_entity, board).await, opened);
    for (seq, request) in [
        (1, query(1, 0, false)),
        (2, register(2, "Herbs", "", 1)),
        (3, remove(3, 1)),
        (4, trade(4, 1, 9)),
    ] {
        assert_eq!(
            exchange(&mut barred, barred_entity, request, seq).await,
            [format!("result {seq} NotAllowed")]
        );
    }

    // Removals refused: another player's post, a post that does not exist.
    assert_eq!(open_board(&mut buyer, buyer_entity, board).await, opened);
    let post = first_page(&mut buyer, buyer_entity, 1).await[0].post;
    assert_eq!(
        exchange(&mut buyer, buyer_entity, remove(2, post), 2).await,
        ["result 2 NotAllowed"]
    );
    assert_eq!(
        exchange(&mut owner, owner_entity, remove(5, post + 1000), 5).await,
        ["result 5 Stale"]
    );
    // Remote trades refused: no such post, the asker's own post, a wrong fee, too little money.
    assert_eq!(
        exchange(&mut buyer, buyer_entity, trade(3, post + 1000, 9), 3).await,
        ["result 3 Stale"]
    );
    assert_eq!(
        exchange(&mut owner, owner_entity, trade(6, post, 9), 6).await,
        ["result 6 NotAllowed"]
    );
    assert_eq!(
        exchange(&mut buyer, buyer_entity, trade(4, post, 8), 4).await,
        ["result 4 PriceChanged"]
    );
    assert_eq!(
        exchange(&mut pauper, pauper_entity, trade(2, post, 9), 2).await,
        ["result 2 NotEnoughMoney"]
    );
    // An owner in another NPC session (its menu, which replaces the board) is busy (ISV-074).
    zone_barrier(&mut owner, owner_entity).await;
    owner.interact(board).unwrap();
    let menu = until(&mut owner, |message| matches!(message, ServerMessage::NpcMenu(_))).await;
    assert_eq!(captured(&menu), ["close SaleBoard None", "menu"]);
    assert_eq!(
        exchange(&mut buyer, buyer_entity, trade(6, post, 9), 6).await,
        ["result 6 Busy"]
    );
    // BLS-006 (Q-1675): the owner's own board session does not make it busy. With its board open
    // the remote trade proceeds: the asker's fee, waiting, then its result; the owner's board
    // session ends, its window closing, before its `TradeState { asked }` and `TradeAsked`.
    assert_eq!(open_board(&mut owner, owner_entity, board).await, opened);
    assert_eq!(
        exchange(&mut buyer, buyer_entity, trade(7, post, 9), 7).await,
        ["update Fee Some(41)", "trade Waiting", "result 7 Ok"]
    );
    let asked = until(&mut owner, |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    assert_eq!(captured(&asked), ["close SaleBoard None", "trade Asked", "asked"]);
    // The session is gone: a board request is refused alone.
    assert_eq!(
        exchange(&mut owner, owner_entity, query(7, 0, false), 7).await,
        ["result 7 NotAllowed"]
    );
    owner.answer_trade(false).unwrap();
    for bot in [&mut buyer, &mut owner] {
        let state = message(bot, |message| match message {
            ServerMessage::TradeState(state) => Some(state.state),
            _ => None,
        })
        .await;
        assert_eq!(state, TradePhase::None);
    }
    // The removal: page 0, then the result.
    assert_eq!(open_board(&mut owner, owner_entity, board).await, opened);
    assert_eq!(
        exchange(&mut owner, owner_entity, remove(8, post), 8).await,
        ["list open=false page=0/1 npc=true", "result 8 Ok"]
    );
    // Boards are not pushed: the others were sent nothing of these changes.
    for (bot, entity) in [(&mut buyer, buyer_entity), (&mut barred, barred_entity)] {
        let seen = zone_barrier(bot, entity).await;
        assert!(captured(&seen).is_empty(), "{seen:?}");
    }

    // A failed session check closes the board's window, then refuses the request.
    gm(&mut pauper, "goto 1 60 60").await;
    assert_eq!(
        exchange(&mut pauper, pauper_entity, query(3, 0, false), 3).await,
        ["close SaleBoard Some(TooFar)", "result 3 NotAllowed"]
    );

    // A run's scene after its money (committed) and its line, in the run's order.
    gm(&mut pauper, "goto 1 5 4").await;
    zone_barrier(&mut pauper, pauper_entity).await;
    pauper.interact(talker).unwrap();
    let seen = until(&mut pauper, |message| {
        matches!(message, ServerMessage::StoryScene(_))
    })
    .await;
    assert_eq!(world.saved(pauper_id).await.money, 22);
    assert_eq!(
        captured(&seen),
        ["update Script Some(22)", "dialog test.answer", "scene 7"]
    );
    let after = zone_barrier(&mut pauper, pauper_entity).await;
    assert!(captured(&after).is_empty(), "{after:?}");
    // Not sent again after a zone change.
    gm(&mut pauper, "zone 2").await;
    let seen = until(&mut pauper, |message| {
        matches!(message, ServerMessage::ZoneChange(_))
    })
    .await;
    assert!(
        !captured(&seen).iter().any(|kind| kind.starts_with("scene")),
        "{seen:?}"
    );
    // A scene during the load would fail the entry as an unexpected message.
    pauper.zone_ready(2).await.unwrap();
    world.tick(1).await.unwrap();
    let seen = session_barrier(&mut pauper).await;
    assert!(
        !captured(&seen).iter().any(|kind| kind.starts_with("scene")),
        "{seen:?}"
    );
    drop((owner, buyer, pauper, barred));
    world.end().await;
}

/// BLS-006 with ISV-075, ISV-076 and ISV-121 (the in-process port of the exchange in the
/// acceptance suite's `t_bls_04`): a board trade between characters in different zones opens on
/// the owner's answer; each zone keeps authority over its own side, the asker's money and the
/// owner's split stack are exchanged when both have decided, both are sent the trade's
/// `InventoryUpdate` and `TradeState { none, done }`, and both sides are saved.
#[tokio::test]
async fn bls_006_a_remote_board_trade_across_zones_exchanges_items_and_money() {
    use cs_bot::proto::{ItemCode, MoneyMove, MoneyPlace, Pos, TradeOffer, TradeReason};

    let _timed = Timed::start("bls_006_remote_exchange");
    let content = board_content().file(
        "tables/items.toml",
        "[[row]]\nid = 2001\nname = 'items.ration'\nstack_max = 8\n",
    );
    let world = World::start(content).await;
    let owner_id = world
        .player(
            Seed::new("Owner")
                .money(100)
                .items(vec![instance(1, 0, 351, 2001, 3)]),
        )
        .await;
    let buyer_id = world
        .player(Seed {
            zone: 2,
            ..Seed::new("Buyer").money(50)
        })
        .await;
    let (mut owner, owner_entity, _) = world.join("Owner", owner_id).await;
    let (mut buyer, buyer_entity, _) = world.join("Buyer", buyer_id).await;
    let state = |reason: Option<TradeReason>| {
        move |message: ServerMessage| match message {
            ServerMessage::TradeState(state) if state.reason == reason => Some(state.state),
            _ => None,
        }
    };

    assert_eq!(
        exchange(&mut owner, owner_entity, register(1, "Ration", "", 20), 1).await,
        [
            "update Fee Some(93)",
            "list open=false page=0/1 npc=false",
            "result 1 Ok"
        ]
    );
    let post = first_page(&mut buyer, buyer_entity, 1).await[0].post;
    assert_eq!(
        exchange(&mut buyer, buyer_entity, trade(2, post, 9), 2).await,
        ["update Fee Some(41)", "trade Waiting", "result 2 Ok"]
    );
    let asked = message(&mut owner, |message| match message {
        ServerMessage::TradeAsked(asked) => Some(asked),
        _ => None,
    })
    .await;
    assert_eq!((asked.from, asked.name.as_str()), (buyer_entity, "Buyer"));
    owner.answer_trade(true).unwrap();
    assert_eq!(message(&mut owner, state(None)).await, TradePhase::Open);
    assert_eq!(message(&mut buyer, state(None)).await, TradePhase::Open);

    // The owner offers 2 of its 3, the buyer 12 of its 41.
    owner
        .offer_trade(TradeOffer {
            seq: 2,
            at: Pos { area: 1, index: 0 },
            serial: 351,
            count: 2,
        })
        .unwrap();
    let offered = message(&mut owner, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == 2 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(offered, ItemCode::Ok);
    buyer
        .move_money(MoneyMove {
            seq: 3,
            from: MoneyPlace::Carried,
            to: MoneyPlace::Trade,
            amount: 12,
        })
        .unwrap();
    let moved = message(&mut buyer, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == 3 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(moved, ItemCode::Ok);
    owner.decide_trade().unwrap();
    buyer.decide_trade().unwrap();
    for (bot, money) in [(&mut owner, 93 + 12), (&mut buyer, 41 - 12)] {
        let update = message(bot, |message| match message {
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Trade => Some(update),
            _ => None,
        })
        .await;
        assert_eq!(update.money, Some(money));
        assert_eq!(
            message(bot, state(Some(TradeReason::Done))).await,
            TradePhase::None
        );
    }

    // Both zones' sides are saved: the owner keeps 1 of serial 351 and the money; the buyer has
    // the 2 under a new serial.
    let saved_owner = world.saved(owner_id).await;
    assert_eq!(saved_owner.money, 105);
    let kept: Vec<_> = saved_owner
        .inventory
        .iter()
        .map(|slot| (slot.item.serial, slot.item.item, slot.item.count))
        .collect();
    assert_eq!(kept, [(351, 2001, 1)]);
    let saved_buyer = world.saved(buyer_id).await;
    assert_eq!(saved_buyer.money, 29);
    let received: Vec<_> = saved_buyer
        .inventory
        .iter()
        .map(|slot| (slot.item.item, slot.item.count))
        .collect();
    assert_eq!(received, [(2001, 2)]);
    assert!(saved_buyer.inventory.iter().all(|slot| slot.item.serial != 351));
    drop((owner, buyer));
    world.end().await;
}
