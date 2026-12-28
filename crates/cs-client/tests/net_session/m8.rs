use cs_client::{
    front::FrontRuntime,
    items::core::{Place, Source},
    session::messages::{
        ClientMessage, EntityId, InventoryReason, ItemCode, ItemInst, ServerMessage, ServiceAction,
        TradePhase, TradeReason, TradeSide,
    },
    world::pick::Selection,
};
use cs_platform::input::{KeyCode, MouseButton};
use cs_server::server::{CombatTestCommand, CombatTestReply, Server};
use cs_storage::{AccountId, CharId, CharacterState, GmLevel, NewCharacter};
use cs_world::entities::{Kind, Life};
use tokio::time::timeout;

use crate::{
    fixture::{FIRST_ZONE as ZONE, WAIT, WORLD, seed_character},
    harness::{LiveSession, Presentation, step_until, step_until_with_dialogs},
};

#[path = "m8_fixture.rs"]
mod scenario;
use scenario::{BuiltRelease, ReleaseOverrides, build_synthetic_release};

#[path = "m8_ui.rs"]
pub(super) mod ui;
use ui::{answer, click, core, count, drag, icon, tap, text, visible};

const BUYER: &str = "ExitBuyer";
const TRADER: &str = "ExitTrader";
const START: [f32; 3] = [6.0, 0.0, 5.0];
const BLADE: u32 = 1002;
const RATIONS: u32 = 2001;
const RAW: u32 = 3001;
const REFINED: u32 = 3002;
const POWDER: u32 = 3003;
const TOKEN: u32 = 4001;
const WORN: Place = (0, 0);
const TARGET_BAG: Place = (1, 0);
const POWDER_BAG: Place = (1, 1);
const BLADE_BAG: Place = (1, 2);
const RATIONS_BAG: Place = (1, 3);
const STORAGE: Place = (2, 0);
const BUYER_TRADE_MONEY: u32 = 7;
const TRADER_TRADE_MONEY: u32 = 3;
const BUYER_AFTER_TRADE: u64 = 768;
const BUYER_AFTER_UPGRADE: u64 = BUYER_AFTER_TRADE - 13;

type Live<'a> = LiveSession<'a>;

// M8 exit (roadmap § M8; client counterpart to T-ISV-16).
#[tokio::test]
async fn t_m8_exit_client_item_windows_live() {
    let (_dir, server) = timeout(WAIT, scenario::server()).await.unwrap();
    let buyer = seed(&server, BUYER, 1000, GmLevel::Player).await;
    let trader = seed(&server, TRADER, 500, GmLevel::GameMaster).await;
    let source = ui::source(&server);
    let presentation = Presentation::new();
    let mut a = Live::enter(&server, &source, &presentation, BUYER).await;
    let mut b = Live::enter(&server, &source, &presentation, TRADER).await;

    for (character, item, count) in [(buyer, RAW, 1), (buyer, POWDER, 2), (trader, TOKEN, 1)] {
        assert_eq!(
            server
                .put_items_for_test(WORLD, ZONE, character, item, count, true)
                .await,
            cs_proto::ItemCode::Ok
        );
    }
    let partner = b.own();
    step_until(
        &mut [&mut a, &mut b],
        "starting items and peer visible",
        |[a, b]| {
            slot(&a.front, TARGET_BAG).is_some_and(|item| item.item == RAW)
                && slot(&a.front, POWDER_BAG).is_some_and(|item| (item.item, item.count) == (POWDER, 2))
                && slot(&b.front, TARGET_BAG).is_some_and(|item| item.item == TOKEN)
                && a.front.world_entities().unwrap().get(partner).is_some()
        },
    )
    .await;

    shop_and_equip(&mut a, &mut b).await;
    repair(&mut a, &mut b).await;
    assert!(
        server
            .set_character_gm_level_for_test(WORLD, ZONE, trader, GmLevel::Player)
            .await
    );
    storage(&mut a).await;
    trade(&mut a, &mut b).await;
    upgrade(&mut a).await;
    seeded_fight_and_pickup(&server, &mut a).await;

    drop((a, b));
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}

async fn seed(server: &Server, name: &str, money: u64, gm: GmLevel) -> CharId {
    CharId(
        seed_character(
            server,
            name,
            gm,
            NewCharacter {
                account_id: AccountId(0),
                world: WORLD,
                slot: 0,
                name: name.into(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![0, 0],
                state: CharacterState {
                    zone: ZONE,
                    position: START,
                    level: 4,
                    hp: 100,
                    money,
                    ..Default::default()
                },
            },
        )
        .await,
    )
}

fn slot(front: &FrontRuntime, place: Place) -> Option<&ItemInst> {
    core(front).copy.slots.get(&place)
}

fn item(front: &FrontRuntime, place: Place, number: u32, count: u32) -> &ItemInst {
    let inst = slot(front, place).unwrap_or_else(|| panic!("empty cell at {place:?}"));
    assert_eq!((inst.item, inst.count), (number, count), "cell {place:?}");
    inst
}

fn money(front: &FrontRuntime, window: &str, field: &str, amount: u64) {
    assert!(visible(front, window));
    assert_eq!(text(front, window, field), amount.to_string(), "{window}.{field}");
}

async fn reply(
    client: &mut Live<'_>,
    since: usize,
    stage: &str,
    accept: impl Fn(&ServerMessage) -> bool,
) -> ServerMessage {
    step_until(&mut [client], stage, |[client]| {
        client.received.iter().skip(since).any(&accept)
    })
    .await;
    client
        .received
        .iter()
        .skip(since)
        .find(|message| accept(message))
        .unwrap()
        .clone()
}

async fn item_ok(client: &mut Live<'_>, since: usize, stage: &str) {
    let message = reply(client, since, stage, |message| {
        matches!(message, ServerMessage::ItemResult { .. })
    })
    .await;
    assert!(
        matches!(
            message,
            ServerMessage::ItemResult {
                code: ItemCode::Ok,
                ..
            }
        ),
        "{stage}: {message:?}"
    );
}

async fn item_reply(client: &mut Live<'_>, since: usize, stage: &str, expected: InventoryReason) {
    item_ok(client, since, stage).await;
    reply(
        client,
        since,
        stage,
        |message| matches!(message, ServerMessage::InventoryUpdate { reason, .. } if *reason == expected),
    )
    .await;
}

fn npc(client: &mut Live<'_>, template: u32) -> EntityId {
    let id = client
        .front
        .world_entities()
        .unwrap()
        .remote()
        .find(|entity| entity.kind == Kind::Npc && entity.template == template)
        .unwrap_or_else(|| panic!("missing scenario NPC {template}"))
        .id;
    client.click_entity(id, MouseButton::Left);
    assert_eq!(client.front.world_target(), Some(Selection::Entity(id)));
    let sent = client.sent.borrow().len();
    client.click_entity(id, MouseButton::Right);
    assert!(
        client
            .sent
            .borrow()
            .iter()
            .skip(sent)
            .any(|request| { matches!(request, ClientMessage::Interact { target } if *target == id) }),
        "right-clicking NPC template {template} did not send Interact"
    );
    id
}

async fn menu(client: &mut Live<'_>, template: u32, menu: u16, choice: &str) {
    let before = client.received.len();
    let id = npc(client, template);
    reply(client, before, "NPC menu reply", |message| {
        matches!(message, ServerMessage::NpcMenu { npc, menu: actual, .. } if *npc == id && *actual == menu)
    }).await;
    assert!(visible(&client.front, "npc_menu"));
    click(client, "npc_menu", choice);
    assert!(!visible(&client.front, "npc_menu"));
}

async fn shop_and_equip(a: &mut Live<'_>, b: &mut Live<'_>) {
    let before = a.received.len();
    let shop = npc(a, 1);
    let opened = reply(
        a,
        before,
        "shop opens",
        |message| matches!(message, ServerMessage::ShopOpen { npc, .. } if *npc == shop),
    )
    .await;
    assert!(
        matches!(&opened, ServerMessage::ShopOpen { entries, .. }
        if entries.iter().any(|entry| entry.item == RATIONS && entry.price == 21)),
        "{opened:?}"
    );
    assert!(visible(&a.front, "shop"));
    assert_eq!(text(&a.front, "shop", "string_item_name"), "1,000");
    assert_eq!(text(&a.front, "shop", "string_page"), "Page 1 of 1");
    assert_eq!(core(&a.front).item(Source::Shop(0, 0)).unwrap().item, RATIONS);
    assert_eq!(core(&a.front).item(Source::Shop(0, 1)).unwrap().item, BLADE);
    icon(a, "shop", "shop_0", true).await;

    let before = a.received.len();
    drag(a, "shop", "shop_0", "inv_bag_3");
    count(a, "Quantity", 2);
    item_reply(a, before, "buy two rations", InventoryReason::Buy).await;
    item(&a.front, RATIONS_BAG, RATIONS, 2);
    icon(a, "shop", "inv_bag_3", true).await;
    assert_eq!(text(&a.front, "shop", "count3"), "2");
    money(&a.front, "shop", "string_item_name", 958);

    let before = a.received.len();
    drag(a, "shop", "inv_bag_3", "shop_0");
    count(a, "Quantity", 1);
    item_reply(a, before, "sell one ration", InventoryReason::Sell).await;
    item(&a.front, RATIONS_BAG, RATIONS, 1);
    money(&a.front, "shop", "string_item_name", 962);

    let before = a.received.len();
    drag(a, "shop", "shop_1", "inv_bag_2");
    item_reply(a, before, "buy the blade", InventoryReason::Buy).await;
    let serial = item(&a.front, BLADE_BAG, BLADE, 1).serial;
    money(&a.front, "shop", "string_item_name", 815);
    click(a, "shop", "btn_close");
    if !visible(&a.front, "inventory") {
        tap(a, KeyCode::KeyI);
    }

    let before = a.received.len();
    let peer_before = b.received.len();
    let wearer = a.own();
    drag(a, "inventory", "inv_bag_2", "inv_worn_0");
    item_reply(a, before, "equip the blade", InventoryReason::Move).await;
    reply(b, peer_before, "peer receives the equipped blade", |message| {
        matches!(message, ServerMessage::EntityLooks { id, equipment, .. }
            if *id == wearer && equipment.iter().any(|entry| entry.slot == 0 && entry.item == BLADE))
    })
    .await;
    assert!(slot(&a.front, BLADE_BAG).is_none());
    assert_eq!(item(&a.front, WORN, BLADE, 1).serial, serial);
    icon(a, "inventory", "inv_worn_0", true).await;
    icon(a, "inventory", "inv_bag_2", false).await;
    money(&a.front, "inventory", "text_gold", 815);
    click(a, "inventory", "btn_close");
}

async fn repair(a: &mut Live<'_>, b: &mut Live<'_>) {
    // T-ISV-16 uses the same GM setup command to make the equipped item repairable.
    let before = b.received.len();
    b.front
        .send_world(ClientMessage::GmCommand {
            line: format!("durability 0 50 {BUYER}"),
        })
        .unwrap();
    reply(b, before, "GM durability setup", |message| {
        matches!(message, ServerMessage::GmResult { ok: true, .. })
    })
    .await;
    step_until(&mut [a], "damaged blade arrives", |[a]| {
        slot(&a.front, WORN).is_some_and(|item| item.durability == 50)
    })
    .await;

    let before = a.received.len();
    menu(a, 2, 2, "repair").await;
    reply(a, before, "repair window opens", |message| {
        matches!(
            message,
            ServerMessage::RepairOpen {
                price_percent: 135,
                ..
            }
        )
    })
    .await;
    money(&a.front, "inventory", "text_gold", 815);
    let before = a.received.len();
    click(a, "inventory", "inv_worn_0");
    item_reply(a, before, "repair the equipped blade", InventoryReason::Repair).await;
    assert_eq!(item(&a.front, WORN, BLADE, 1).durability, 101);
    icon(a, "inventory", "inv_worn_0", true).await;
    money(&a.front, "inventory", "text_gold", 781);
    click(a, "inventory", "btn_close");
}

async fn storage(a: &mut Live<'_>) {
    let before = a.received.len();
    menu(a, 3, 1, "store").await;
    reply(a, before, "storage opens", |message| {
        matches!(message, ServerMessage::StorageOpen { area: 2, money: 0, slots, .. } if slots.is_empty())
    }).await;
    money(&a.front, "storage", "string_item_name", 772);
    money(&a.front, "storage", "string_wareitem_name", 0);
    let serial = item(&a.front, RATIONS_BAG, RATIONS, 1).serial;

    let before = a.received.len();
    drag(a, "storage", "inv_bag_3", "storage_0");
    item_reply(a, before, "deposit the ration", InventoryReason::Storage).await;
    assert!(slot(&a.front, RATIONS_BAG).is_none());
    assert_eq!(item(&a.front, STORAGE, RATIONS, 1).serial, serial);
    icon(a, "storage", "storage_0", true).await;
    icon(a, "storage", "inv_bag_3", false).await;
    money(&a.front, "storage", "string_item_name", 772);
    money(&a.front, "storage", "string_wareitem_name", 0);

    let before = a.received.len();
    drag(a, "storage", "storage_0", "inv_bag_3");
    item_reply(a, before, "withdraw the ration", InventoryReason::Storage).await;
    assert!(slot(&a.front, STORAGE).is_none());
    assert_eq!(item(&a.front, RATIONS_BAG, RATIONS, 1).serial, serial);
    icon(a, "storage", "storage_0", false).await;
    icon(a, "storage", "inv_bag_3", true).await;
    money(&a.front, "storage", "string_item_name", 772);
    money(&a.front, "storage", "string_wareitem_name", 0);
    click(a, "storage", "btn_close");
}

// T-IWN-09 (IWN-082 to IWN-085): the live exchange, from invitation to settlement.
async fn trade<'a>(a: &mut Live<'a>, b: &mut Live<'a>) {
    const WAITING: &str = "items.trade.waiting";
    const ASKED: &str = "items.trade.asked";
    const CONFIRM: &str = "items.trade.confirm";
    let (buyer, trader) = (a.own(), b.own());
    let a_before = a.received.len();
    let b_before = b.received.len();
    a.click_entity(trader, MouseButton::Left);
    assert_eq!(a.front.world_target(), Some(Selection::Entity(trader)));
    tap(a, KeyCode::KeyT);
    let asked_state = |message: &ServerMessage| {
        matches!(message, ServerMessage::TradeState { state: TradePhase::Asked, partner: Some(partner), .. }
            if partner.id == buyer)
    };
    let invitation = |message: &ServerMessage| matches!(message, ServerMessage::TradeAsked { from, name } if *from == buyer && name == BUYER);
    step_until_with_dialogs(
        &mut [a, b],
        "trade invitation",
        WAIT,
        &[WAITING, ASKED],
        |[a, b]| {
            a.received.iter().skip(a_before).any(|message| {
                matches!(
                    message,
                    ServerMessage::TradeState {
                        state: TradePhase::Waiting,
                        ..
                    }
                )
            }) && b.received.iter().skip(b_before).any(asked_state)
                && b.received.iter().skip(b_before).any(invitation)
        },
    )
    .await;
    let replies = b.received.iter().skip(b_before);
    assert!(
        replies.clone().position(asked_state).unwrap() < replies.clone().position(invitation).unwrap(),
        "specs/32 (46, trade): the server must send TradeState {{ asked }} before TradeAsked; received {:?}",
        replies.collect::<Vec<_>>()
    );
    answer(b, ASKED);
    step_until_with_dialogs(
        &mut [a, b],
        "trade opens on both clients",
        WAIT,
        &[WAITING],
        |clients| {
            clients.iter().all(|client| {
                visible(&client.front, "trade")
                    && client.received.iter().any(|message| {
                        matches!(
                            message,
                            ServerMessage::TradeState {
                                state: TradePhase::Open,
                                ..
                            }
                        )
                    })
            })
        },
    )
    .await;
    money(&a.front, "trade", "string_money_inv", 772);
    money(&b.front, "trade", "string_money_inv", 500);

    let ration = item(&a.front, RATIONS_BAG, RATIONS, 1).serial;
    let token = item(&b.front, TARGET_BAG, TOKEN, 1).serial;
    offer(a, b, "inv_bag_3", ration, BUYER_TRADE_MONEY).await;
    offer(b, a, "inv_bag_0", token, TRADER_TRADE_MONEY).await;
    icon(a, "trade", "trade_own_0", true).await;
    icon(b, "trade", "trade_partner_0", true).await;
    money(&a.front, "trade", "string_money_my", BUYER_TRADE_MONEY.into());
    money(&b.front, "trade", "string_money_other", BUYER_TRADE_MONEY.into());
    money(&a.front, "trade", "string_money_inv", 765);
    money(&b.front, "trade", "string_money_inv", 497);

    let a_before = a.received.len();
    let b_before = b.received.len();
    click(a, "trade", "btn_trade_my");
    answer(a, CONFIRM);
    reply(a, a_before, "buyer's trade decision", |message| {
        matches!(
            message,
            ServerMessage::TradeState {
                state: TradePhase::Open,
                decided_self: true,
                ..
            }
        )
    })
    .await;
    reply(b, b_before, "trader sees buyer's decision", |message| {
        matches!(
            message,
            ServerMessage::TradeState {
                state: TradePhase::Open,
                decided_partner: true,
                ..
            }
        )
    })
    .await;
    assert!(ui::node(&a.front, "trade", "btn_trade_my").disabled);
    assert!(ui::node(&b.front, "trade", "btn_trade_other").disabled);

    let a_before = a.received.len();
    let b_before = b.received.len();
    click(b, "trade", "btn_trade_my");
    answer(b, CONFIRM);
    for (client, before, balance) in [(&mut *a, a_before, BUYER_AFTER_TRADE), (&mut *b, b_before, 504)] {
        let terminal = |message: &ServerMessage| {
            matches!(
                message,
                ServerMessage::TradeState {
                    state: TradePhase::None,
                    ..
                }
            )
        };
        let update = |message: &ServerMessage| {
            matches!(message, ServerMessage::InventoryUpdate { reason: InventoryReason::Trade, money: Some(amount), .. }
                if *amount == balance)
        };
        let result = reply(client, before, "trade completes", terminal).await;
        assert!(
            matches!(
                result,
                ServerMessage::TradeState {
                    reason: Some(TradeReason::Done),
                    ..
                }
            ),
            "{result:?}"
        );
        let replies = client.received.get(before..).unwrap();
        assert!(
            replies
                .iter()
                .take_while(|message| !terminal(message))
                .any(update),
            "specs/32 (46, trade): InventoryUpdate {{ trade }} must precede TradeState {{ none, done }}; received {replies:?}"
        );
        assert!(!visible(&client.front, "trade"));
        tap(client, KeyCode::KeyI);
        money(&client.front, "inventory", "text_gold", balance);
    }
    assert!(slot(&a.front, RATIONS_BAG).is_none());
    assert_eq!(item(&a.front, BLADE_BAG, TOKEN, 1).serial, token);
    assert_eq!(item(&b.front, TARGET_BAG, RATIONS, 1).serial, ration);
    icon(a, "inventory", "inv_bag_2", true).await;
    icon(a, "inventory", "inv_bag_3", false).await;
    icon(b, "inventory", "inv_bag_0", true).await;
    click(a, "inventory", "btn_close");
}

async fn offer<'a>(from: &mut Live<'a>, to: &mut Live<'a>, bag: &str, serial: u64, coins: u32) {
    let from_before = from.received.len();
    let to_before = to.received.len();
    drag(from, "trade", bag, "trade_own_0");
    item_ok(from, from_before, "trade item accepted").await;
    icon(from, "trade", bag, false).await;

    let from_before = from.received.len();
    click(from, "trade", "btn_gold");
    count(from, "Amount", coins);
    item_ok(from, from_before, "trade money accepted").await;
    for (client, before, side, source, cell, field) in [
        (
            from,
            from_before,
            TradeSide::Own,
            Source::TradeOwn(0),
            "trade_own_0",
            "string_money_my",
        ),
        (
            to,
            to_before,
            TradeSide::Partner,
            Source::TradePartner(0),
            "trade_partner_0",
            "string_money_other",
        ),
    ] {
        reply(client, before, "trade item and money offer arrives", |message| {
            matches!(message, ServerMessage::TradeOffers { side: actual, items, money }
                if *actual == side && *money == u64::from(coins) && items.iter().any(|entry| entry.inst.serial == serial))
        }).await;
        assert_eq!(core(&client.front).item(source).unwrap().serial, serial);
        icon(client, "trade", cell, true).await;
        money(&client.front, "trade", field, coins.into());
    }
}

// T-IWN-10 (IWN-086 to IWN-089): stage the upgrade and verify the result and fee.
async fn upgrade(a: &mut Live<'_>) {
    let before = a.received.len();
    let service = npc(a, 4);
    reply(
        a,
        before,
        "item service opens",
        |message| matches!(message, ServerMessage::ServiceOpen { npc, service: 1 } if *npc == service),
    )
    .await;
    money(&a.front, "item_service", "text_gold", BUYER_AFTER_TRADE);
    let serial = item(&a.front, TARGET_BAG, RAW, 1).serial;
    drag(a, "item_service", "a_slot_0", "target");
    icon(a, "item_service", "target", true).await;
    drag(a, "item_service", "a_slot_1", "powder");
    icon(a, "item_service", "powder", true).await;
    item(&a.front, POWDER_BAG, POWDER, 2);

    let before = a.received.len();
    click(a, "item_service", "btn_ok");
    let result = reply(a, before, "perform the item upgrade", |message| {
        matches!(message, ServerMessage::ServiceResult { .. })
    })
    .await;
    assert!(
        matches!(&result, ServerMessage::ServiceResult {
        service: 1, action: ServiceAction::Perform, code: ItemCode::Ok, outcome: 1, result: Some(result), ..
    } if result.inst.item == REFINED && result.inst.serial == serial),
        "{result:?}"
    );
    let replies = a.received.get(before..).unwrap();
    assert!(
        replies
            .iter()
            .take_while(|message| !matches!(message, ServerMessage::ServiceResult { .. }))
            .any(|message| {
                matches!(
                    message,
                    ServerMessage::InventoryUpdate {
                        reason: InventoryReason::Service,
                        ..
                    }
                )
            }),
        "specs/32 (46, ServiceResult): InventoryUpdate {{ service }} must precede ServiceResult; received {replies:?}"
    );
    assert_eq!(item(&a.front, TARGET_BAG, REFINED, 1).serial, serial);
    assert!(slot(&a.front, POWDER_BAG).is_none());
    money(&a.front, "item_service", "text_gold", BUYER_AFTER_UPGRADE);
    icon(a, "item_service", "a_result", true).await;
    // A request or a run only blocks presses: the button is not disabled meanwhile (UIS-030, Q-2474).
    step_until(&mut [a], "upgrade playback settles", |[a]| {
        let node = ui::node(&a.front, "item_service", "btn_cancel");
        !node.disabled && !node.ignores_input
    })
    .await;
    click(a, "item_service", "btn_close");
    assert!(!visible(&a.front, "item_service"));
}

// T-IWN-12 (IWN-095): open the seeded corpse's loot and take its contents.
async fn seeded_fight_and_pickup(server: &Server, a: &mut Live<'_>) {
    let Some(CombatTestReply::Spawned(enemy)) = server
        .test_combat(
            WORLD,
            ZONE,
            CombatTestCommand::SpawnCopy {
                template: 5,
                at: START,
            },
        )
        .await
    else {
        panic!("spawn the seeded fight's monster");
    };
    step_until(&mut [a], "seeded monster is visible", |[a]| {
        a.front.world_entities().unwrap().get(enemy).is_some()
    })
    .await;
    a.click_entity(enemy, MouseButton::Left);
    assert_eq!(a.front.world_target(), Some(Selection::Entity(enemy)));
    let before = a.received.len();
    let sent = a.sent.borrow().len();
    tap(a, KeyCode::KeyR);
    assert!(
        a.sent
            .borrow()
            .iter()
            .skip(sent)
            .any(|request| matches!(request, ClientMessage::AttackStart { target } if *target == enemy))
    );
    // Drive the manual simulation clock while the live socket delivers the attack.
    let hz = u64::from(server.config().worlds.first().unwrap().tick_rate_hz);
    let deadline = tokio::time::Instant::now() + WAIT;
    while a.entity(enemy).life == Life::Alive {
        assert!(
            tokio::time::Instant::now() < deadline,
            "seeded fight: no monster death"
        );
        assert!(matches!(
            server
                .test_combat(WORLD, ZONE, CombatTestCommand::AdvanceTicks(hz))
                .await,
            Some(CombatTestReply::TickTimes { .. })
        ));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        a.step();
    }
    let killer = a.own();
    reply(a, before, "seeded fight death", |message| {
        matches!(message,
        ServerMessage::Death { id, killer: Some(source) } if *id == enemy && *source == killer)
    })
    .await;
    let ServerMessage::LootAvailable { bundle, .. } = reply(a, before, "seeded drop appears", |message| {
        matches!(message, ServerMessage::LootAvailable { corpse: Some(corpse), .. } if *corpse == enemy)
    }).await else { unreachable!() };
    assert_eq!(a.entity(bundle).kind, Kind::Item);
    assert_eq!(a.entity(bundle).bundle_corpse, Some(enemy));

    // ENT-072 and ENT-121: the corpse is pickable after its death presentation ends.
    step_until(&mut [a], "seeded corpse is pickable", |[a]| {
        a.entity(enemy).life == Life::Corpse
    })
    .await;
    let before = a.received.len();
    let sent = a.sent.borrow().len();
    a.click_entity(enemy, MouseButton::Right);
    assert!(
        a.sent
            .borrow()
            .iter()
            .skip(sent)
            .any(|request| matches!(request, ClientMessage::LootOpen { bundle: id } if *id == bundle))
    );
    let ServerMessage::LootContents {
        entries,
        money: coins,
        ..
    } = reply(
        a,
        before,
        "open seeded loot",
        |message| matches!(message, ServerMessage::LootContents { bundle: id, .. } if *id == bundle),
    )
    .await
    else {
        unreachable!()
    };
    assert!(!entries.is_empty(), "seeded bundle must contain an item");
    assert!(visible(&a.front, "loot"));
    let expected_coins = if coins == 0 {
        String::new()
    } else {
        coins.to_string()
    };
    assert_eq!(text(&a.front, "loot", "text_money"), expected_coins);
    for entry in &entries {
        let item = core(&a.front).item(Source::Loot(entry.index)).unwrap();
        assert_eq!((item.item, item.count), (entry.item, entry.count));
        icon(a, "loot", &format!("loot_{}", entry.index), true).await;
    }

    let count_in_bag = |front: &FrontRuntime, number| -> u32 {
        core(front)
            .copy
            .slots
            .iter()
            .filter(|((area, _), item)| *area == TARGET_BAG.0 && item.item == number)
            .map(|(_, item)| item.count)
            .sum()
    };
    let mut expected_items = std::collections::BTreeMap::new();
    for entry in &entries {
        *expected_items
            .entry(entry.item)
            .or_insert_with(|| count_in_bag(&a.front, entry.item)) += entry.count;
    }

    let before = a.received.len();
    click(a, "loot", "btn_take_all");
    item_reply(a, before, "pick up the seeded loot", InventoryReason::PickUp).await;
    reply(
        a,
        before,
        "loot window closes after pickup",
        |message| matches!(message, ServerMessage::LootClosed { bundle: id, .. } if *id == bundle),
    )
    .await;
    let takes = entries.len() + usize::from(coins != 0);
    step_until(&mut [a], "all loot takes acknowledged", |[a]| {
        a.received
            .iter()
            .skip(before)
            .filter(|message| {
                matches!(
                    message,
                    ServerMessage::ItemResult {
                        code: ItemCode::Ok,
                        ..
                    }
                )
            })
            .count()
            == takes
    })
    .await;
    assert!(!visible(&a.front, "loot"));
    tap(a, KeyCode::KeyI);
    money(&a.front, "inventory", "text_gold", BUYER_AFTER_UPGRADE + coins);
    for (number, expected) in expected_items {
        assert_eq!(
            count_in_bag(&a.front, number),
            expected,
            "picked up item {number}"
        );
    }
}
