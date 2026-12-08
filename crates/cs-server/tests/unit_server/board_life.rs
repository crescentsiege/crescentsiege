//! The sale boards on the running server (specs/4F BLS-001 to BLS-009, BLS-045): sessions, pages,
//! registration checks and fees, removal, and the posts' life in memory.

use std::collections::BTreeMap;

use cs_bot::proto::{
    ClientMessage as C, InventoryReason, ItemCode, NpcWindow, NpcWindowClose, SaleBoardList, SaleBoardQuery,
    SaleBoardRegister, SaleBoardRemove, SaleBoardTrade, SaleKind,
};

use super::*;

const SELL: SaleKind = SaleKind::Sell;
const BUY: SaleKind = SaleKind::Buy;
const ANYWHERE: &str = "enabled = true\nanywhere = true";

/// A board release with `settings` (`key = value` lines of `[sale_board]`; the server-only keys
/// go to `profile/world/boards.toml`, BLS-050) and an NPC whose menu offers the sell (0) and
/// buy (1) boards.
fn board_content(settings: &str) -> Content {
    let (world, shared): (Vec<_>, Vec<_>) = settings.lines().partition(|line| {
        ["anywhere", "posts", "per_character", "lifetime", "sweep"]
            .iter()
            .any(|key| line.split('=').next().map(str::trim) == Some(key))
    });
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n\
             [parts]\nvalues = ['looks', 'items', 'boards']\n",
        )
        .file("profile/boards.toml", &format!("[sale_board]\n{}\n", shared.join("\n")))
        .file("profile/world/boards.toml", &format!("[sale_board]\n{}\n", world.join("\n")))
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
            "[[row]]\nid = 1\nchoices = [{control = 'sell', action = 'sale_board', arg = 1}, \
             {control = 'buy', action = 'sale_board', arg = 0}]\n",
        )
        .zone("[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n")
}

/// The board's players: (name, money, GM level).
const PLAYERS: [(&str, u64, GmLevel); 6] = [
    ("Owner", 100, GmLevel::Player),
    ("Buyer", 50, GmLevel::Player),
    ("Broke", 0, GmLevel::Player),
    ("Helper", 50, GmLevel::Helper),
    ("Master", 50, GmLevel::GameMaster),
    ("Limited", 50, GmLevel::Player),
];

async fn players(world: &World) -> BTreeMap<&'static str, CharId> {
    let mut ids = BTreeMap::new();
    for (name, money, gm) in PLAYERS {
        ids.insert(name, world.player(Seed::new(name).money(money).gm(gm)).await);
    }
    ids
}

/// Joins `name`; its bot, entity and the board NPC.
async fn enter(world: &World, ids: &BTreeMap<&str, CharId>, name: &str) -> (Bot, EntityId, EntityId) {
    let (bot, entity, entry) = world.join(name, ids[name]).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    (bot, entity, npc)
}

fn board_reply(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::InventoryUpdate(_)
            | ServerMessage::SaleBoardList(_)
            | ServerMessage::TradeState(_)
            | ServerMessage::ItemResult(_)
    )
}

async fn list(bot: &mut Bot) -> SaleBoardList {
    message(bot, |message| match message {
        ServerMessage::SaleBoardList(value) => Some(value),
        ServerMessage::ItemResult(value) => panic!("result before the board list: {value:?}"),
        _ => None,
    })
    .await
}

async fn fee(bot: &mut Bot, balance: u64) {
    let reply = message(bot, |message| board_reply(&message).then_some(message)).await;
    let ServerMessage::InventoryUpdate(update) = reply else {
        panic!("the fee's update came after {reply:?}")
    };
    assert_eq!(
        (update.reason, update.money),
        (InventoryReason::Fee, Some(balance))
    );
}

async fn refused(bot: &mut Bot, seq: u16, code: ItemCode) {
    let reply = message(bot, |message| board_reply(&message).then_some(message)).await;
    let ServerMessage::ItemResult(result) = reply else {
        panic!("a refusal sent {reply:?}")
    };
    assert_eq!((result.seq, result.code), (seq, code));
}

async fn result(bot: &mut Bot, seq: u16, code: ItemCode) -> cs_bot::proto::ItemResult {
    let result = message(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, code);
    result
}

fn query(bot: &Bot, seq: u16, kind: SaleKind, page: u16, open: bool) {
    bot.sale_board_query(SaleBoardQuery {
        seq,
        kind,
        page,
        open,
    })
    .unwrap();
}

async fn page(bot: &mut Bot, seq: u16, kind: SaleKind, requested: u16, open: bool) -> SaleBoardList {
    query(bot, seq, kind, requested, open);
    let page = list(bot).await;
    result(bot, seq, ItemCode::Ok).await;
    assert_eq!((page.kind, page.open), (kind, open));
    page
}

fn register(bot: &Bot, seq: u16, kind: SaleKind, price: u64, title: &str) {
    bot.sale_board_register(SaleBoardRegister {
        seq,
        kind,
        title: title.into(),
        memo: "é".repeat(25),
        price,
    })
    .unwrap();
}

async fn posted(bot: &mut Bot, seq: u16, kind: SaleKind, balance: u64) -> SaleBoardList {
    fee(bot, balance).await;
    let page = list(bot).await;
    assert_eq!((page.kind, page.open), (kind, false));
    result(bot, seq, ItemCode::Ok).await;
    page
}

/// A removal's page and `ok`, with no inventory change (no refund) before them.
async fn removed(bot: &mut Bot, seq: u16) -> SaleBoardList {
    let seen = until(
        bot,
        |m| matches!(m, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await;
    assert!(
        !seen
            .iter()
            .any(|m| matches!(m, ServerMessage::InventoryUpdate(_))),
        "{seen:?}"
    );
    let [
        ..,
        ServerMessage::SaleBoardList(page),
        ServerMessage::ItemResult(result),
    ] = &seen[..]
    else {
        panic!("{seen:?}")
    };
    assert_eq!(result.code, ItemCode::Ok);
    page.clone()
}

fn remove(bot: &Bot, seq: u16, kind: SaleKind, post: u32) {
    bot.sale_board_remove(SaleBoardRemove { seq, kind, post })
        .unwrap();
}

async fn menu(bot: &mut Bot, npc: EntityId, choice: u8) {
    bot.interact(npc).unwrap();
    message(bot, |message| match message {
        ServerMessage::NpcMenu(menu) if menu.npc == npc && menu.menu == 1 => Some(()),
        _ => None,
    })
    .await;
    bot.npc_menu_choice(npc, 1, choice).unwrap();
}

/// BLS-001, BLS-002: with `enabled` false every board request is `unavailable` and the menu
/// action is refused. Without `anywhere` a request needs the session the NPC menu action opens
/// (`not_allowed` before it and after the window closes); the action sends `SaleBoardList { open,
/// npc }` of the kind its `arg` names. Pages hold 20 posts in creation order, a page past the end
/// shows the last, and an owner's departure removes its posts.
#[tokio::test]
async fn bls_001_002_disabled_boards_sessions_pages_and_departure() {
    let _timed = Timed::start("bls_001_002");
    let world = World::start(board_content("enabled = false\nanywhere = true")).await;
    let ids = players(&world).await;
    let (mut player, _, npc) = enter(&world, &ids, "Owner").await;
    query(&player, 1, SELL, 0, true);
    refused(&mut player, 1, ItemCode::Unavailable).await;
    register(&player, 2, SELL, 0, "");
    refused(&mut player, 2, ItemCode::Unavailable).await;
    remove(&player, 3, SELL, 1);
    refused(&mut player, 3, ItemCode::Unavailable).await;
    player
        .sale_board_trade(SaleBoardTrade {
            seq: 4,
            kind: SELL,
            post: 1,
            fee: 0,
        })
        .unwrap();
    refused(&mut player, 4, ItemCode::Unavailable).await;
    menu(&mut player, npc, 0).await;
    message(&mut player, |message| match message {
        ServerMessage::NpcWindowClose(close) if close.window == NpcWindow::Menu => Some(()),
        _ => None,
    })
    .await;
    drop(player);
    world.end().await;

    let world = World::start(board_content("enabled = true")).await;
    let ids = players(&world).await;
    let (mut owner, _, npc) = enter(&world, &ids, "Owner").await;
    query(&owner, 1, SELL, 0, true);
    refused(&mut owner, 1, ItemCode::NotAllowed).await;
    menu(&mut owner, npc, 0).await;
    let opened = list(&mut owner).await;
    assert_eq!(
        (opened.kind, opened.open, opened.page, opened.npc),
        (SELL, true, 0, Some(npc))
    );
    let seen = session_barrier(&mut owner).await;
    assert!(
        !seen.iter().any(|m| matches!(m, ServerMessage::ItemResult(_))),
        "{seen:?}"
    );
    for count in 1..=45 {
        register(&owner, count + 1, SELL, 0, "");
        let page = posted(&mut owner, count + 1, SELL, 100).await;
        assert_eq!(
            (page.total, page.page, page.npc),
            (count, (count - 1) / 20, Some(npc))
        );
    }
    for (seq, requested, expected, length) in [(47, 0, 0, 20), (48, 1, 1, 20), (49, 7, 2, 5)] {
        let page = page(&mut owner, seq, SELL, requested, false).await;
        assert_eq!(
            (page.pages, page.page, page.total, page.posts.len()),
            (3, expected, 45, length)
        );
        assert_eq!(page.posts[0].post, u32::from(expected) * 20 + 1);
    }
    let other = page(&mut owner, 50, BUY, 7, true).await;
    assert_eq!((other.page, other.pages, other.total), (0, 1, 0));
    owner
        .send(C::NpcWindowClose(NpcWindowClose {
            npc,
            window: NpcWindow::SaleBoard,
            code: None,
            detail: None,
        }))
        .unwrap();
    query(&owner, 51, SELL, 0, false);
    refused(&mut owner, 51, ItemCode::NotAllowed).await;
    menu(&mut owner, npc, 1).await;
    assert_eq!(list(&mut owner).await.kind, BUY);

    let (mut buyer, _, buyer_npc) = enter(&world, &ids, "Buyer").await;
    menu(&mut buyer, buyer_npc, 0).await;
    assert_eq!(list(&mut buyer).await.total, 45);
    // The logout's answer comes after what the owner was already sent.
    session_barrier(&mut owner).await;
    owner.logout().await.unwrap();
    assert_eq!(page(&mut buyer, 1, SELL, 0, false).await.total, 0);
    drop(buyer);
    world.end().await;
}

/// BLS-004, BLS-045: registration checks in order — the rule `sale_board_allowed`
/// (`not_allowed`), `price_max`, room on the board and per character (`no_space`), the fee
/// (`not_enough_money`) — then the title and memo are cut at whole characters within
/// `title_max` and `memo_max`, the post gets the next id and the fee of its kind is taken.
#[tokio::test]
async fn bls_004_045_registration_refusal_order_cut_texts_and_fees() {
    let _timed = Timed::start("bls_004_045");
    let settings =
        format!("{ANYWHERE}\nposts = 2\nper_character = 1\nprice_max = 50\nfees.buy = 3\nfees.sell = 7");
    let world = World::start(board_content(&settings)).await;
    let ids = players(&world).await;
    let (mut owner, _, _) = enter(&world, &ids, "Owner").await;
    let (mut buyer, _, _) = enter(&world, &ids, "Buyer").await;
    let (mut broke, _, _) = enter(&world, &ids, "Broke").await;
    let (mut limited, _, _) = enter(&world, &ids, "Limited").await;
    register(&limited, 1, BUY, 0, "");
    refused(&mut limited, 1, ItemCode::NotAllowed).await;
    register(&broke, 1, SELL, 0, "");
    refused(&mut broke, 1, ItemCode::NotEnoughMoney).await;
    let title = format!("{}é123456789", "a".repeat(19));
    register(&owner, 1, SELL, 50, &title);
    let post = posted(&mut owner, 1, SELL, 93).await.posts.remove(0);
    assert_eq!((post.title, post.memo.len()), ("a".repeat(19), 40));
    register(&owner, 2, SELL, 0, "");
    refused(&mut owner, 2, ItemCode::NoSpace).await;
    register(&buyer, 1, SELL, 0, "");
    posted(&mut buyer, 1, SELL, 43).await;
    register(&broke, 2, SELL, 51, "");
    refused(&mut broke, 2, ItemCode::NotAllowed).await;
    register(&broke, 3, SELL, 0, "");
    refused(&mut broke, 3, ItemCode::NoSpace).await;
    register(&owner, 3, BUY, 0, "");
    let buy = posted(&mut owner, 3, BUY, 90).await;
    assert!(buy.posts[0].title.is_empty());
    assert!(buy.posts[0].post > post.post);
    let mut balances = Vec::new();
    for name in ["Owner", "Buyer", "Broke"] {
        balances.push(world.saved(ids[name]).await.money);
    }
    assert_eq!(balances, [90, 43, 0]);
    drop((owner, buyer, broke, limited));
    world.end().await;
}

/// BLS-005: a post is removed by its owner or a GM of `gm_level` (`not_allowed` below), from
/// the board it is on (`stale` elsewhere and once gone), then page 0 and `ok` with no
/// inventory change: the fee is not refunded.
#[tokio::test]
async fn bls_005_owner_and_gm_remove_without_refund() {
    let _timed = Timed::start("bls_005");
    let world = World::start(board_content(&format!("{ANYWHERE}\nfees.sell = 7\ngm_level = 2"))).await;
    let ids = players(&world).await;
    let (mut owner, _, _) = enter(&world, &ids, "Owner").await;
    let (mut helper, _, _) = enter(&world, &ids, "Helper").await;
    let (mut master, _, _) = enter(&world, &ids, "Master").await;
    for (seq, balance) in [(1, 93), (2, 86)] {
        register(&owner, seq, SELL, 0, "");
        posted(&mut owner, seq, SELL, balance).await;
    }
    let posts = page(&mut owner, 3, SELL, 0, false).await.posts;
    remove(&helper, 1, SELL, posts[0].post);
    refused(&mut helper, 1, ItemCode::NotAllowed).await;
    remove(&owner, 4, BUY, posts[0].post);
    refused(&mut owner, 4, ItemCode::Stale).await;
    remove(&owner, 5, SELL, posts[0].post);
    assert_eq!(removed(&mut owner, 5).await.page, 0);
    remove(&master, 1, SELL, posts[1].post);
    let page = removed(&mut master, 1).await;
    assert_eq!((page.page, page.total), (0, 0));
    remove(&master, 2, SELL, posts[1].post);
    refused(&mut master, 2, ItemCode::Stale).await;
    assert_eq!(world.saved(ids["Owner"]).await.money, 86);
    drop((owner, helper, master));
    world.end().await;
}

/// BLS-007, BLS-009: a character's posts go when it is renamed, deleted or leaves the world
/// (to character select), and a new session posts again; posts are never stored, so a restart
/// empties the boards, while the fees taken stay with the character.
#[tokio::test]
async fn bls_007_009_rename_delete_and_departure_remove_posts_and_a_restart_empties_boards() {
    let _timed = Timed::start("bls_007_009");
    let world = World::start_restartable(board_content(&format!("{ANYWHERE}\nfees.sell = 7")), |_| ()).await;
    let ids = players(&world).await;
    let (mut owner, _, _) = enter(&world, &ids, "Owner").await;
    let (mut buyer, _, _) = enter(&world, &ids, "Buyer").await;
    let (mut master, _, _) = enter(&world, &ids, "Master").await;
    register(&owner, 1, SELL, 50, "");
    posted(&mut owner, 1, SELL, 93).await;
    assert_eq!(page(&mut buyer, 1, SELL, 0, true).await.posts.len(), 1);
    assert!(gm_reply(&mut master, "rename Owner Seller").await.ok);
    assert!(page(&mut buyer, 2, SELL, 0, true).await.posts.is_empty());

    register(&owner, 2, SELL, 50, "");
    posted(&mut owner, 2, SELL, 86).await;
    assert_eq!(page(&mut buyer, 3, SELL, 0, true).await.posts.len(), 1);
    owner.return_to_character_select().await.unwrap();
    assert!(page(&mut buyer, 4, SELL, 0, true).await.posts.is_empty());
    let entered = owner.select_character(ids["Owner"].0).await.unwrap();
    owner.zone_ready(entered.zone).await.unwrap();
    register(&owner, 3, SELL, 0, "");
    posted(&mut owner, 3, SELL, 79).await;
    assert_eq!(page(&mut buyer, 5, SELL, 0, true).await.posts.len(), 1);
    owner.return_to_character_select().await.unwrap();
    let deleted = owner.delete_character(ids["Owner"].0, "Seller").await.unwrap();
    assert_eq!(deleted.result, cs_bot::proto::DeleteCharacterReason::Ok);
    assert!(page(&mut buyer, 6, SELL, 0, true).await.posts.is_empty());

    register(&buyer, 7, SELL, 0, "");
    posted(&mut buyer, 7, SELL, 43).await;
    drop((owner, buyer, master));
    let world = world.restart().await;
    let (mut buyer, _, _) = enter(&world, &ids, "Buyer").await;
    assert_eq!(page(&mut buyer, 1, SELL, 0, true).await.total, 0);
    assert_eq!(world.saved(ids["Buyer"]).await.money, 43);
    drop(buyer);
    world.end().await;
}

/// BLS-008: board requests are class `items`: on the harness's still limiter clock a burst of
/// `rate_items_burst` of them passes and each is answered in order; the requests past it get no
/// reply, and once the bucket refills the next is answered.
#[tokio::test]
async fn bls_008_board_requests_spend_the_items_bucket() {
    let _timed = Timed::start("bls_008");
    let world = World::start_with(board_content(ANYWHERE), |config| {
        config.limits.rate_items_burst = 4
    })
    .await;
    let owner_id = world.player(Seed::new("Owner").money(100)).await;
    let (mut owner, _, _) = world.join("Owner", owner_id).await;
    for seq in 1..=6 {
        if seq % 2 == 0 {
            register(&owner, seq, SELL, 1, "");
        } else {
            query(&owner, seq, SELL, 0, false);
        }
    }
    let seen = session_barrier(&mut owner).await;
    let results: Vec<_> = seen
        .iter()
        .filter_map(|m| match m {
            ServerMessage::ItemResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [
            (1, ItemCode::Ok),
            (2, ItemCode::Ok),
            (3, ItemCode::Ok),
            (4, ItemCode::Ok)
        ]
    );
    // A second later the bucket has room again; the dropped requests never get a reply.
    world.advance(Duration::from_secs(1)).await.unwrap();
    query(&owner, 7, SELL, 0, false);
    let seen = until(
        &mut owner,
        |m| matches!(m, ServerMessage::ItemResult(result) if result.seq == 7),
    )
    .await;
    assert!(
        !seen
            .iter()
            .any(|m| matches!(m, ServerMessage::ItemResult(result) if result.seq != 7)),
        "{seen:?}"
    );
    let page = seen.iter().find_map(|m| match m {
        ServerMessage::SaleBoardList(page) => Some(page),
        _ => None,
    });
    assert_eq!(page.map(|page| page.total), Some(2));
    drop(owner);
    world.end().await;
}
