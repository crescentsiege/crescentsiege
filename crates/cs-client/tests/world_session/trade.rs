use super::*;

use cs_client::session::messages::{
    DespawnReason, ItemDetail, MoneyPlace, TradeEntry, TradePartner, TradePhase, TradeReason, TradeSide,
    state_bits,
};
use cs_formats::layout::NodeKind;
use cs_platform::input::{NamedKey, TextEvent};
use cs_profile::ProfileSource;
use cs_ui::{
    BoxAnswer,
    controls::{
        ControlState,
        list::{INHERIT_COLOUR, Row, RowSpan},
    },
    message_box::BoxStyle,
};

const TRADE: &str = "trade";
const DIALOG: &str = "count_dialog";
const PARTNER: &str = "Entity 11";
const WAITING: &str = "items.trade.waiting";
const ASKED: &str = "items.trade.asked";
const CONFIRM: &str = "items.trade.confirm";

fn setup(script: WorldScript, local_checks: bool, block_world: bool) -> (FrontRuntime, FrameLoop, Recording) {
    setup_with(script, local_checks, block_world, "")
}

fn setup_with(
    script: WorldScript,
    local_checks: bool,
    block_world: bool,
    extra_strings: &str,
) -> (FrontRuntime, FrameLoop, Recording) {
    setup_full(
        script,
        (local_checks, block_world),
        (extra_strings, "", ""),
        |_| {},
    )
}

/// [setup_with], with `extra_items` added at the end of `profile/ui/items.toml` (so first in `[iwn.trade]`),
/// `extra_children` added to the trade layout and `shape` editing the content after the fixture tables.
fn setup_full(
    script: WorldScript,
    (local_checks, block_world): (bool, bool),
    (extra_strings, extra_items, extra_children): (&str, &str, &str),
    shape: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    let mut source = fixture::source(false, false).unwrap();
    source.insert(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction='trade'\nkeys=['KeyT']\n[[bind]]\naction='window:inventory'\nkeys=['KeyI']\n[[bind]]\naction='window:skills'\nkeys=['KeyK']\n[[bind]]\naction='hud.world_map'\nkeys=['KeyM']",
    );
    source.insert(
        cs_profile::engine::controls::CONTROLS_FILE,
        format!(
            "[controls]\nblocking_windows={}",
            if block_world { "['trade']" } else { "[]" }
        ),
    );
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    for (name, asset, attrs) in [
        (TRADE, "trade-test", "place='centre'"),
        (DIALOG, "count-test", ""),
        ("inventory", "item-test", ""),
        ("skills", "plain-test", ""),
        ("world_map", "plain-test", ""),
        ("shop", "plain-test", ""),
        ("storage", "plain-test", ""),
        ("options", "plain-test", "styles=['hides_others']"),
    ] {
        let path = format!("ui/{asset}.cslayout");
        registry += &format!("[{name}]\nlayout='{path}'\n{attrs}\n");
        source.insert(path, layout::write(&layout_source("[0,0,250,150]", "")).unwrap());
    }
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert(
        cs_profile::MANIFEST_ID,
        "name='trade-tests'\nversion='1.0.0'\nprofile_api='3.0'",
    );
    let mut strings = String::from(
        r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy?"
"items.count.amount" = "Amount"
"items.count.quantity" = "Quantity"
"items.code.failed" = "Offer rejected"
"items.trade.waiting" = "{self} asked {other}"
"items.trade.asked" = "{other} asked {self}"
"items.trade.confirm" = "Confirm trade?"
"items.trade.cannot" = "Cannot trade"
"items.trade.refused_auto" = "Trade refused automatically"
"items.trade.declined" = "{other} declined"
"items.trade.cancelled" = "Trade with {other} cancelled"
"items.trade.busy" = "{other} is busy"
"items.trade.too_far" = "{other} is too far"
"items.trade.not_allowed" = "Trade with {other} disallowed"
"items.trade.blocked" = "{other} blocked trade"
"items.trade.failed" = "Trade with {other} failed"
"items.trade.done" = "Trade with {other} completed"
"items.trade.left" = "{other} left the trade"
"items.trade.fixture_detail" = "{side} has no space"
"#,
    );
    strings.push_str(extra_strings);
    source.insert("strings/en/items.toml", strings);
    source.insert(
        "profile/ui/items.toml",
        format!(
            r#"
[iwn]
reply_timeout = 1
money_colours = [{{at_least=0,colour=0xff001100}}]
area_kinds = [
    {{kind='items_bag',role='inv',area='bag',count_offset=20}},
    {{kind='items_own',role='trade_own',count_offset=30}},
    {{kind='items_partner',role='trade_partner',count_offset=40}}
]
[iwn.trade]
blocks = ['inventory','skills','world_map']
local_checks = {local_checks}
money_start = 15
money_above = 12
name_colours = [
    {{when='player_enemy',colour=0xff004411}},
    {{when='player_enemy & kind:player & in_party',colour=0xff116633}},
    {{when='friend',colour=0xff667744}}
]
money_colours = [{{at_least=15,colour=0xff223344}},{{at_least=0,colour=0xff445566}}]
asking_colour = 0xff123456
{extra_items}
"#
        ),
    );
    movement_session_from(script, &source, |content| {
        fixture_tables(content);
        fixture_layouts(content);
        shape(content);
        let text = "kind='text'\nfont={role='default',size=12}";
        let mut children = String::from(extra_children);
        for (id, rect, kind) in [
            ("text_id_my", "[0,0,100,20]", text),
            ("text_id_other", "[130,0,250,20]", text),
            ("own0", "[10,35,30,55]", "kind='area'\narea_kind='items_own'"),
            ("own1", "[45,35,65,55]", "kind='area'\narea_kind='items_own'"),
            (
                "partner0",
                "[130,35,150,55]",
                "kind='area'\narea_kind='items_partner'",
            ),
            ("bag0", "[10,75,30,95]", "kind='area'\narea_kind='items_bag'"),
            ("bag1", "[45,75,65,95]", "kind='area'\narea_kind='items_bag'"),
            ("count20", "[10,75,30,95]", text),
            ("count30", "[10,35,30,55]", text),
            ("count40", "[130,35,150,55]", text),
            ("string_money_my", "[70,35,125,55]", text),
            ("string_money_other", "[165,35,220,55]", text),
            ("string_money_inv", "[10,105,65,125]", text),
            ("btn_gold", "[70,95,100,125]", "kind='button'"),
            ("btn_trade_my", "[105,95,135,125]", "kind='button'\nmode='toggle'"),
            (
                "btn_trade_other",
                "[140,95,170,125]",
                "kind='button'\nmode='toggle'",
            ),
            ("btn_close", "[175,95,205,125]", "kind='button'"),
            ("btn_gold2", "[210,95,240,125]", "kind='button'"),
        ] {
            children += &node("root.children", id, rect, kind);
            // UIS-030: the decision buttons have an image per role, `ui/<id>_<role>.ktx2`.
            if id.starts_with("btn_trade_") {
                for role in 0..4 {
                    children += &node(
                        "root.children.children",
                        "",
                        "[0,0,30,30]",
                        &format!("kind='image'\nrole={role}\ntexture='ui/{id}_{role}.ktx2'\nuv=[0,0,1,1]"),
                    );
                }
            }
        }
        content.layouts.insert(
            "ui/trade-test.cslayout".into(),
            layout_source("[0,0,250,150]", &children),
        );
        let cover = node("root.children", "cover_button", "[0,0,250,150]", "kind='button'");
        content.layouts.insert(
            "ui/plain-test.cslayout".into(),
            layout_source("[0,0,250,150]", &cover),
        );
    })
}

fn base() -> WorldScript {
    WorldScript::new(OWN)
        .at(
            0,
            target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 2, state_bits::IN_PARTY),
        )
        .at(
            0,
            snapshot(
                100,
                0,
                100,
                vec![(at(BAG, 0), stack(100, 5)), (at(BAG, 1), stack(200, 1))],
            ),
        )
}

fn state(phase: TradePhase, own: bool, partner: bool) -> ServerMessage {
    ServerMessage::TradeState {
        state: phase,
        partner: Some(TradePartner {
            id: OTHER,
            name: PARTNER.into(),
        }),
        decided_self: own,
        decided_partner: partner,
        reason: None,
        detail: None,
    }
}

#[test]
fn q1031_iwn_083_trade_partner_uses_friend_colour() {
    use cs_client::session::social::FriendEntry;

    let trigger = ClientMessage::Emote { action: 1 };
    let script = base().on_send(
        trigger.clone(),
        [
            (0, state(TradePhase::Open, false, false)),
            (
                10,
                ServerMessage::FriendList {
                    friends: vec![FriendEntry {
                        name: PARTNER.to_ascii_lowercase(),
                        online: true,
                        party: false,
                    }],
                },
            ),
        ],
    );
    let (mut front, mut clock, _) = setup(script, true, true);
    let colour = |front: &FrontRuntime| {
        let NodeKind::Text(style) = &control_node(front, TRADE, "text_id_other").kind else {
            panic!("partner name should be a text control");
        };
        style.colour
    };
    front.send_world(trigger).unwrap();
    advance(&mut front, &mut clock, 2);
    assert!(visible(&front, TRADE));
    assert_eq!(colour(&front), 0xff116633);
    advance(&mut front, &mut clock, 10);
    assert_eq!(colour(&front), 0xff667744);
}

#[test]
fn t_inp_12_open_trade_only_zooms_after_the_ui_declines_the_wheel() {
    use cs_engine::scene::camera::Camera;
    use cs_platform::input::{WheelSource, WheelSteps};

    let trigger = ClientMessage::Emote { action: 1 };
    let script = base().on_send(trigger.clone(), [(0, state(TradePhase::Open, false, false))]);
    let (mut front, mut clock, _) = setup(script, true, true);
    front.send_world(trigger).unwrap();
    advance(&mut front, &mut clock, 2);
    assert!(visible(&front, TRADE));
    let window = front.ui.windows.named_window(TRADE).unwrap();
    let [left, top, right, bottom] = front.ui.windows.window(window).unwrap().rect();
    let y = f64::from(top + bottom) * 0.5;
    let zoom = |front: &mut FrontRuntime, clock: &mut FrameLoop, x| {
        front.queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
        front.queue_input(InputEvent::Wheel(WheelSteps {
            x: 0.0,
            y: 1.0,
            source: WheelSource::Lines,
        }));
        step_player(front, clock);
        assert!(!front.input.frame.world_handlers);
        let mut camera = Camera::default();
        front
            .world_controls()
            .unwrap()
            .build_camera(&FlatWorld, &front.content.profile, None, &mut camera);
        camera.distance
    };
    assert_close(zoom(&mut front, &mut clock, f64::from(left + right) * 0.5), 7.0);
    assert_close(zoom(&mut front, &mut clock, f64::from(right + 20)), 6.6);
}

fn end(reason: TradeReason, detail: Option<ItemDetail>) -> ServerMessage {
    ServerMessage::TradeState {
        state: TradePhase::None,
        partner: None,
        decided_self: false,
        decided_partner: false,
        reason: Some(reason),
        detail,
    }
}

fn invitation() -> [(u32, ServerMessage); 2] {
    [
        (0, state(TradePhase::Asked, false, false)),
        (
            0,
            ServerMessage::TradeAsked {
                from: OTHER,
                name: PARTNER.into(),
            },
        ),
    ]
}

fn ask_request() -> ClientMessage {
    ClientMessage::TradeAsk { target: OTHER }
}

fn select_partner() -> ClientMessage {
    ClientMessage::Target { target: Some(OTHER) }
}

fn advance(front: &mut FrontRuntime, clock: &mut FrameLoop, frames: usize) {
    for _ in 0..frames {
        clock.run(front);
    }
}

fn tap(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode) {
    key(front, code, true);
    clock.run(front);
    key(front, code, false);
    clock.run(front);
}

fn dialog_enter(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
}

fn dialog_text(front: &mut FrontRuntime, clock: &mut FrameLoop, value: &str) {
    front.queue_input(InputEvent::Text(TextEvent::Chars(value.into())));
    clock.run(front);
}

fn trade_mouse(front: &mut FrontRuntime, clock: &mut FrameLoop, control: &str, state: ButtonState) {
    mouse(
        front,
        clock,
        MouseButton::Left,
        state,
        point(front, TRADE, control),
    );
}

fn trade_click(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str) {
    trade_mouse(front, clock, name, ButtonState::Pressed);
    trade_mouse(front, clock, name, ButtonState::Released);
}

fn visible(front: &FrontRuntime, name: &str) -> bool {
    front
        .ui
        .windows
        .named_window(name)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| window.accepts_input())
}

fn show(front: &mut FrontRuntime, name: &str) {
    let id = front.ui.windows.create(name, 1).unwrap();
    front.ui.windows.show(id, true);
}

fn control_node<'a>(front: &'a FrontRuntime, window: &str, name: &str) -> &'a cs_ui::tree::UiNode {
    window_tree(front, window)
        .node(control(front, window, name))
        .unwrap()
}

fn assert_box(front: &FrontRuntime, role: &str, text: &str, style: BoxStyle) {
    let request = front.ui.messages.focused().unwrap().request();
    assert_eq!(
        (&*request.role, &*request.text, request.style),
        (role, text, style)
    );
}

fn answer(front: &mut FrontRuntime, clock: &mut FrameLoop, role: &str, answer: BoxAnswer) {
    assert!(front.dispatch(ScreenAction::BoxAnswer {
        role: role.into(),
        answer,
        text: None
    }));
    advance(front, clock, 2);
}

fn sent(recording: &Recording) -> Vec<ClientMessage> {
    recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| {
            matches!(
                message,
                ClientMessage::TradeAsk { .. }
                    | ClientMessage::TradeAnswer { .. }
                    | ClientMessage::TradeOffer { .. }
                    | ClientMessage::TradeDecide
                    | ClientMessage::TradeCancel
                    | ClientMessage::MoneyMove { .. }
                    | ClientMessage::NpcWindowClose { .. }
                    | ClientMessage::InventoryRequest
            )
        })
        .collect()
}

fn notice(front: &FrontRuntime, text: &str) {
    assert!(
        front.hud().unwrap().lines().iter().any(|line| line.text == text),
        "missing {text:?}"
    );
}

fn assert_closed(front: &FrontRuntime) {
    let core = item_core(front);
    assert_eq!(core.copy.trade_phase, Some(TradePhase::None));
    assert!(!visible(front, TRADE));
    assert!(!visible(front, DIALOG));
    assert!(front.ui.messages.focused().is_none());
    assert!(core.hand.is_none() && core.count.is_none());
    assert!(core.copy.trade_own.items.is_empty() && core.copy.trade_partner.items.is_empty());
    assert_eq!(core.copy.trade_own.money, 0);
    assert_eq!(core.copy.trade_partner.money, 0);
    assert!(!core.locked(front.ui.windows.named_window(TRADE).unwrap()));
}

fn own_offer(seq: u16, count: u32) -> ClientMessage {
    ClientMessage::TradeOffer {
        seq,
        at: at(BAG, 0),
        serial: 100,
        count,
    }
}

fn offers(side: TradeSide, item: u32, count: u32, money: u64) -> ServerMessage {
    ServerMessage::TradeOffers {
        side,
        items: vec![TradeEntry {
            index: 0,
            inst: stack(item, count),
        }],
        money,
    }
}

fn result(seq: u16, code: ItemCode) -> ServerMessage {
    ServerMessage::ItemResult {
        seq,
        code,
        detail: None,
    }
}

#[test]
fn t_iwn_09_submit_offers_clear_decisions_and_commit() {
    let mut partner_stack = stack(100, 3);
    partner_stack.serial = 330;
    let partner_offer = ServerMessage::TradeOffers {
        side: TradeSide::Partner,
        items: vec![TradeEntry {
            index: 0,
            inst: partner_stack.clone(),
        }],
        money: 25,
    };
    let money = ClientMessage::MoneyMove {
        seq: 2,
        from: MoneyPlace::Carried,
        to: MoneyPlace::Trade,
        amount: 15,
    };
    let update = ServerMessage::InventoryUpdate {
        reason: InventoryReason::Trade,
        changes: vec![
            SlotChange {
                pos: at(BAG, 0),
                inst: Some(stack(100, 1)),
            },
            SlotChange {
                pos: at(BAG, 2),
                inst: Some(partner_stack),
            },
        ],
        money: Some(110),
        weight: None,
        areas: None,
        notice: None,
    };
    let script = base()
        .on_send(
            ask_request(),
            [
                (0, state(TradePhase::Waiting, false, false)),
                (12, state(TradePhase::Open, false, true)),
            ],
        )
        .on_send(own_offer(0, 2), [(8, result(0, ItemCode::Failed))])
        .on_send(
            own_offer(1, 2),
            [
                (0, offers(TradeSide::Own, 100, 2, 0)),
                (0, result(1, ItemCode::Ok)),
            ],
        )
        .on_send(
            money.clone(),
            [
                (0, offers(TradeSide::Own, 100, 2, 15)),
                (0, result(2, ItemCode::Ok)),
            ],
        )
        .on_send(
            own_offer(3, 2),
            [
                (0, offers(TradeSide::Own, 100, 4, 15)),
                (0, result(3, ItemCode::Ok)),
            ],
        )
        .on_send(
            ClientMessage::TradeDecide,
            [(0, state(TradePhase::Open, true, false)), (12, partner_offer)],
        )
        .on_send(
            ClientMessage::TradeDecide,
            [(0, update), (0, end(TradeReason::Done, None))],
        );
    let (mut front, mut clock, recording) = setup(script, true, true);
    advance(&mut front, &mut clock, 2);
    front.send_world(select_partner()).unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyT);
    assert_eq!(sent(&recording), [ask_request()]);
    assert_box(&front, WAITING, "Test Player asked Entity 11", BoxStyle::Cancel);
    assert!(!front.input.frame.world_handlers);
    tap(&mut front, &mut clock, KeyCode::KeyI);
    assert!(!visible(&front, "inventory"));
    advance(&mut front, &mut clock, 8);
    assert!(visible(&front, TRADE));
    assert!(front.ui.messages.focused().is_none());
    assert!(control_node(&front, TRADE, "btn_trade_other").disabled);
    let name = control_node(&front, TRADE, "text_id_other");
    assert_eq!(name.text.as_deref(), Some(PARTNER));
    assert!(matches!(&name.kind, NodeKind::Text(style) if style.colour == 0xff116633));

    // A single display of the stack is carried through the shared entry.
    for seq in 0..2 {
        trade_mouse(&mut front, &mut clock, "bag0", ButtonState::Pressed);
        assert!(item_core(&front).hand.is_some());
        trade_mouse(&mut front, &mut clock, "own1", ButtonState::Released);
        assert_eq!(
            control_node(&front, DIALOG, "edit_trade").text.as_deref(),
            Some("5")
        );
        dialog_text(&mut front, &mut clock, "6");
        dialog_enter(&mut front, &mut clock);
        assert!(visible(&front, DIALOG));
        named_key(&mut front, &mut clock, KeyCode::Backspace, NamedKey::Backspace);
        dialog_text(&mut front, &mut clock, "2");
        dialog_enter(&mut front, &mut clock);
        assert_eq!(sent(&recording).last(), Some(&own_offer(seq, 2)));
        if seq == 0 {
            let id = front.ui.windows.named_window(TRADE).unwrap();
            assert!(item_core(&front).locked(id));
            trade_click(&mut front, &mut clock, "btn_close");
            named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            advance(&mut front, &mut clock, 6);
            assert!(visible(&front, TRADE));
            assert_eq!(sent(&recording).last(), Some(&own_offer(0, 2)));
            notice(&front, "Offer rejected");
        } else {
            advance(&mut front, &mut clock, 2);
        }
    }
    assert!(!control_node(&front, TRADE, "btn_trade_other").disabled);
    assert_eq!(control_node(&front, TRADE, "count20").text.as_deref(), Some("3"));
    assert_eq!(control_node(&front, TRADE, "count30").text.as_deref(), Some("2"));
    assert_eq!(item_core(&front).copy.slots.get(&(BAG, 0)).unwrap().count, 5);
    trade_mouse(&mut front, &mut clock, "own0", ButtonState::Pressed);
    assert!(item_core(&front).hand.is_none());
    trade_mouse(&mut front, &mut clock, "own0", ButtonState::Released);

    trade_click(&mut front, &mut clock, "btn_gold");
    let edit = control_node(&front, DIALOG, "edit_trade");
    assert_eq!(edit.text.as_deref(), Some("15"));
    let trade_id = front.ui.windows.named_window(TRADE).unwrap();
    let count_id = front.ui.windows.named_window(DIALOG).unwrap();
    let [_, top, _, bottom] = front.ui.windows.window(trade_id).unwrap().rect();
    let [_, count_top, _, count_bottom] = front.ui.windows.window(count_id).unwrap().rect();
    assert_eq!((count_top + count_bottom) / 2, (top + bottom) / 2 - 12);
    dialog_enter(&mut front, &mut clock);
    advance(&mut front, &mut clock, 2);
    assert_eq!(sent(&recording).last(), Some(&money));
    let offered = control_node(&front, TRADE, "string_money_my");
    assert_eq!(offered.text.as_deref(), Some("15"));
    assert!(matches!(&offered.kind, NodeKind::Text(style) if style.colour == 0xffffffff));
    assert_eq!(
        control_node(&front, TRADE, "string_money_inv").text.as_deref(),
        Some("85")
    );
    assert_eq!(item_core(&front).copy.money, 100);

    trade_mouse(&mut front, &mut clock, "bag0", ButtonState::Pressed);
    trade_mouse(&mut front, &mut clock, "own1", ButtonState::Released);
    assert_eq!(
        control_node(&front, DIALOG, "edit_trade").text.as_deref(),
        Some("3")
    );
    dialog_text(&mut front, &mut clock, "2");
    dialog_enter(&mut front, &mut clock);
    advance(&mut front, &mut clock, 2);
    assert_eq!(sent(&recording).last(), Some(&own_offer(3, 2)));

    trade_click(&mut front, &mut clock, "btn_trade_my");
    assert_box(&front, CONFIRM, "Confirm trade?", BoxStyle::YesNo);
    dialog_enter(&mut front, &mut clock);
    advance(&mut front, &mut clock, 2);
    assert!(control_node(&front, TRADE, "btn_trade_my").disabled);
    advance(&mut front, &mut clock, 8);
    assert!(!control_node(&front, TRADE, "btn_trade_my").disabled);
    assert_eq!(control_node(&front, TRADE, "count40").text.as_deref(), Some("3"));
    let partner_money = control_node(&front, TRADE, "string_money_other");
    assert_eq!(partner_money.text.as_deref(), Some("25"));
    assert!(matches!(&partner_money.kind, NodeKind::Text(style) if style.colour == 0xff223344));
    trade_click(&mut front, &mut clock, "btn_trade_my");
    answer(&mut front, &mut clock, CONFIRM, BoxAnswer::Yes);
    assert_closed(&front);
    assert_eq!(item_core(&front).copy.money, 110);
    assert_eq!(item_core(&front).copy.slots.get(&(BAG, 0)).unwrap().count, 1);
    notice(&front, "Trade with Entity 11 completed");
    assert_eq!(
        sent(&recording),
        [
            ask_request(),
            own_offer(0, 2),
            own_offer(1, 2),
            money,
            own_offer(3, 2),
            ClientMessage::TradeDecide,
            ClientMessage::TradeDecide,
        ]
    );
}

#[test]
fn t_iwn_09_request_checks_waiting_cancel_and_server_refusals() {
    let refusals = [
        (TradeReason::Busy, "Entity 11 is busy"),
        (TradeReason::Blocked, "Entity 11 blocked trade"),
        (TradeReason::TooFar, "Entity 11 is too far"),
        (TradeReason::NotAllowed, "Trade with Entity 11 disallowed"),
    ];
    let mut script = base()
        .at(0, target_spawn(12, EntityKind::Player, 0.0, 8.0, 1, 0))
        .at(0, target_spawn(13, EntityKind::Npc, 0.0, 1.0, 1, 0))
        .at(
            0,
            target_spawn(14, EntityKind::Player, 0.0, 1.0, 1, state_bits::DEAD),
        )
        .on_send(ask_request(), [(0, state(TradePhase::Waiting, false, false))])
        .on_send(
            ClientMessage::TradeCancel,
            [(0, end(TradeReason::Cancelled, None))],
        );
    for (reason, _) in refusals {
        script = script.on_send(ask_request(), [(0, end(reason, None))]);
    }
    let (mut front, mut clock, recording) = setup(script, true, true);
    advance(&mut front, &mut clock, 2);
    for target in [None, Some(OWN), Some(12), Some(13), Some(14)] {
        front.send_world(ClientMessage::Target { target }).unwrap();
        tap(&mut front, &mut clock, KeyCode::KeyT);
    }
    assert!(sent(&recording).is_empty());
    notice(&front, "Cannot trade");

    front.send_world(select_partner()).unwrap();
    show(&mut front, "shop");
    tap(&mut front, &mut clock, KeyCode::KeyT);
    assert!(sent(&recording).is_empty());
    front
        .ui
        .windows
        .hide(front.ui.windows.named_window("shop").unwrap());
    tap(&mut front, &mut clock, KeyCode::KeyT);
    assert_box(&front, WAITING, "Test Player asked Entity 11", BoxStyle::Cancel);
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    advance(&mut front, &mut clock, 2);
    assert_closed(&front);
    notice(&front, "Trade with Entity 11 cancelled");
    for (_, text) in refusals {
        tap(&mut front, &mut clock, KeyCode::KeyT);
        advance(&mut front, &mut clock, 2);
        assert_closed(&front);
        notice(&front, text);
    }
    assert_eq!(
        sent(&recording),
        [
            ask_request(),
            ClientMessage::TradeCancel,
            ask_request(),
            ask_request(),
            ask_request(),
            ask_request(),
        ]
    );

    let script = base().on_send(
        ClientMessage::TradeAsk { target: OWN },
        [(0, end(TradeReason::NotAllowed, None))],
    );
    let (mut front, mut clock, recording) = setup(script, false, true);
    front
        .send_world(ClientMessage::Target { target: Some(OWN) })
        .unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyT);
    assert_eq!(sent(&recording), [ClientMessage::TradeAsk { target: OWN }]);
}

// IWN-081 (Q-1621): sending `TradeAsk` prints `items.trade.asking` once, with the target's name, in
// `iwn.trade.asking_colour`; without the string nothing prints.
#[test]
fn q1621_iwn_081_asking_to_trade_prints_the_asking_line() {
    const LINE: &str = "Test Player asks Entity 11 to trade";
    let asking = |front: &FrontRuntime| -> Vec<u32> {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text.contains("to trade"))
            .map(|line| {
                assert_eq!(line.text, LINE);
                line.colour
            })
            .collect()
    };
    for defined in [true, false] {
        let script = base().on_send(ask_request(), [(0, state(TradePhase::Waiting, false, false))]);
        let strings = if defined {
            "\"items.trade.asking\" = \"{self} asks {other} to trade\"\n"
        } else {
            ""
        };
        let (mut front, mut clock, recording) = setup_with(script, true, true, strings);
        advance(&mut front, &mut clock, 2);
        front.send_world(select_partner()).unwrap();
        tap(&mut front, &mut clock, KeyCode::KeyT);
        advance(&mut front, &mut clock, 2);
        assert_eq!(sent(&recording), [ask_request()]);
        assert_box(&front, WAITING, "Test Player asked Entity 11", BoxStyle::Cancel);
        let expected: &[u32] = if defined { &[0xff123456] } else { &[] };
        assert_eq!(asking(&front), expected, "string defined: {defined}");
    }
}

#[test]
fn t_iwn_09_incoming_decline_automatic_refusal_and_npc_close() {
    let decline = ClientMessage::TradeAnswer { accept: false };
    let script = base()
        .on_send(select_partner(), invitation())
        .on_send(select_partner(), invitation())
        .on_send(select_partner(), invitation())
        .on_send(select_partner(), invitation())
        .at(
            0,
            ServerMessage::ShopOpen {
                npc: 15,
                shop: 1,
                currency: 0,
                tax_percent: 0,
                entries: vec![],
                grant: None,
                pages: 1,
                page_size: 1,
            },
        )
        .at(
            0,
            ServerMessage::StorageOpen {
                npc: 16,
                area: 2,
                size: 16,
                pages: 1,
                money: 0,
                slots: vec![],
            },
        );
    let script = (0..4).fold(script, |script, _| {
        script.on_send(decline.clone(), [(0, end(TradeReason::Declined, None))])
    });
    let (mut front, mut clock, recording) = setup(script, true, false);
    advance(&mut front, &mut clock, 2);
    for (name, npc, kind) in [("shop", 15, NpcWindow::Shop), ("storage", 16, NpcWindow::Storage)] {
        show(&mut front, name);
        front.send_world(select_partner()).unwrap();
        advance(&mut front, &mut clock, 3);
        assert!(!visible(&front, name));
        assert_closed(&front);
        let close = ClientMessage::NpcWindowClose {
            npc,
            window: kind,
            code: None,
            detail: None,
        };
        assert!(sent(&recording).ends_with(&[close, decline.clone()]));
    }
    front
        .settings_store()
        .commit("social.refuse_trade", toml::Value::Boolean(true))
        .unwrap();
    advance(&mut front, &mut clock, 2);
    front.send_world(select_partner()).unwrap();
    advance(&mut front, &mut clock, 3);
    assert_closed(&front);
    notice(&front, "Trade refused automatically");

    front
        .settings_store()
        .commit("social.refuse_trade", toml::Value::Boolean(false))
        .unwrap();
    advance(&mut front, &mut clock, 2);
    tap(&mut front, &mut clock, KeyCode::KeyM);
    assert!(visible(&front, "world_map"));
    tap(&mut front, &mut clock, KeyCode::KeyM);
    assert!(!visible(&front, "world_map"));
    open(&mut front, &mut clock);
    front.send_world(select_partner()).unwrap();
    advance(&mut front, &mut clock, 2);
    assert!(!visible(&front, "inventory"));
    assert!(front.input.frame.world_handlers);
    tap(&mut front, &mut clock, KeyCode::KeyI);
    tap(&mut front, &mut clock, KeyCode::KeyK);
    tap(&mut front, &mut clock, KeyCode::KeyM);
    assert!(!visible(&front, "inventory") && !visible(&front, "skills"));
    assert!(!visible(&front, "world_map"));
    assert_box(&front, ASKED, "Entity 11 asked Test Player", BoxStyle::YesNo);
    answer(&mut front, &mut clock, ASKED, BoxAnswer::No);
    assert_closed(&front);
    notice(&front, "Entity 11 declined");
    assert_eq!(
        sent(&recording)
            .iter()
            .filter(|message| **message == decline)
            .count(),
        4
    );
}

fn open_incoming(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    let (mut front, mut clock, recording) = setup(script, true, true);
    advance(&mut front, &mut clock, 2);
    open(&mut front, &mut clock);
    front.send_world(select_partner()).unwrap();
    advance(&mut front, &mut clock, 2);
    assert_box(&front, ASKED, "Entity 11 asked Test Player", BoxStyle::YesNo);
    answer(&mut front, &mut clock, ASKED, BoxAnswer::Yes);
    assert!(visible(&front, TRADE));
    assert!(!front.input.frame.world_handlers);
    (front, clock, recording)
}

#[test]
fn t_iwn_09_cancel_from_close_escape_confirmation_or_hiding() {
    let script = base()
        .on_send(select_partner(), invitation())
        .on_send(
            ClientMessage::TradeAnswer { accept: true },
            [(0, state(TradePhase::Open, false, false))],
        )
        .on_send(
            ClientMessage::TradeCancel,
            [(0, end(TradeReason::Cancelled, None))],
        );
    for cause in ["close", "escape", "confirmation", "hide"] {
        let (mut front, mut clock, recording) = open_incoming(script.clone());
        match cause {
            "close" => trade_click(&mut front, &mut clock, "btn_close"),
            "escape" => {
                trade_click(&mut front, &mut clock, "btn_gold");
                assert!(visible(&front, DIALOG));
                named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
                assert!(!visible(&front, DIALOG) && visible(&front, TRADE));
                named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            }
            "confirmation" => {
                trade_click(&mut front, &mut clock, "btn_trade_my");
                answer(&mut front, &mut clock, CONFIRM, BoxAnswer::No);
            }
            _ => {
                trade_mouse(&mut front, &mut clock, "bag0", ButtonState::Pressed);
                trade_mouse(&mut front, &mut clock, "own0", ButtonState::Released);
                assert!(item_core(&front).hand.is_some());
                show(&mut front, "options");
                assert!(!visible(&front, TRADE));
            }
        }
        advance(&mut front, &mut clock, 5);
        assert_closed(&front);
        assert_eq!(
            sent(&recording),
            [
                ClientMessage::TradeAnswer { accept: true },
                ClientMessage::TradeCancel
            ],
            "{cause}"
        );
        notice(&front, "Trade with Entity 11 cancelled");
    }
}

#[test]
fn t_iwn_09_offer_timeout_unlocks_and_requests_inventory() {
    let script = base()
        .on_send(select_partner(), invitation())
        .on_send(
            ClientMessage::TradeAnswer { accept: true },
            [(0, state(TradePhase::Open, false, false))],
        )
        .on_send(
            ClientMessage::TradeCancel,
            [(0, end(TradeReason::Cancelled, None))],
        );
    let (mut front, mut clock, recording) = open_incoming(script);
    trade_mouse(&mut front, &mut clock, "bag1", ButtonState::Pressed);
    trade_mouse(&mut front, &mut clock, "own0", ButtonState::Released);
    // The pending offer only blocks presses: `btn_close` is not disabled and keeps its look (Q-2474).
    assert!(control_node(&front, TRADE, "btn_close").ignores_input);
    assert!(!control_node(&front, TRADE, "btn_close").disabled);
    assert_eq!(
        sent(&recording).last(),
        Some(&ClientMessage::TradeOffer {
            seq: 0,
            at: at(BAG, 1),
            serial: 200,
            count: 1,
        })
    );
    advance(&mut front, &mut clock, 24);
    assert!(visible(&front, TRADE));
    assert!(!control_node(&front, TRADE, "btn_close").ignores_input);
    assert_eq!(sent(&recording).last(), Some(&ClientMessage::InventoryRequest));
    assert!(item_core(&front).copy.trade_own.items.is_empty());
    assert!(item_core(&front).item(Source::TradeBag((BAG, 1))).is_some());
    trade_click(&mut front, &mut clock, "btn_close");
    advance(&mut front, &mut clock, 2);
    assert_closed(&front);
}

#[test]
fn t_iwn_09_server_ends_trade_on_failure_timeout_and_departure() {
    let detail = ItemDetail {
        text: "items.trade.fixture_detail".parse().unwrap(),
        args: vec![PARTNER.into()],
    };
    let script = base()
        .on_send(select_partner(), invitation())
        .on_send(
            ClientMessage::TradeAnswer { accept: true },
            [(0, state(TradePhase::Open, false, true))],
        )
        .on_send(
            ClientMessage::TradeDecide,
            [(0, end(TradeReason::Failed, Some(detail)))],
        );
    let (mut front, mut clock, recording) = open_incoming(script);
    trade_click(&mut front, &mut clock, "btn_trade_my");
    answer(&mut front, &mut clock, CONFIRM, BoxAnswer::Yes);
    assert_closed(&front);
    assert_eq!(item_core(&front).copy.money, 100);
    assert_eq!(item_core(&front).copy.slots.get(&(BAG, 0)).unwrap().count, 5);
    notice(&front, "Entity 11 has no space");
    assert_eq!(sent(&recording).last(), Some(&ClientMessage::TradeDecide));

    let script = base().on_send(
        ask_request(),
        [
            (0, state(TradePhase::Waiting, false, false)),
            (12, end(TradeReason::Cancelled, None)),
        ],
    );
    let (mut front, mut clock, recording) = setup(script, true, true);
    front.send_world(select_partner()).unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyT);
    assert_box(&front, WAITING, "Test Player asked Entity 11", BoxStyle::Cancel);
    advance(&mut front, &mut clock, 10);
    assert_closed(&front);
    assert_eq!(sent(&recording), [ask_request()]);

    // The server reports 'left' for death, range, zone, logout and disconnect.
    for signal in [
        ServerMessage::Death {
            id: OTHER,
            killer: None,
        },
        ServerMessage::EntityDespawn {
            id: OTHER,
            reason: DespawnReason::OutOfRange,
        },
        ServerMessage::EntityDespawn {
            id: OTHER,
            reason: DespawnReason::Zone,
        },
        ServerMessage::EntityDespawn {
            id: OTHER,
            reason: DespawnReason::Left,
        },
    ] {
        let script = base().on_send(select_partner(), invitation()).on_send(
            ClientMessage::TradeAnswer { accept: true },
            [
                (0, state(TradePhase::Open, false, false)),
                (12, signal),
                (12, end(TradeReason::Left, None)),
            ],
        );
        let (mut front, mut clock, recording) = open_incoming(script);
        trade_click(&mut front, &mut clock, "btn_trade_my");
        assert_box(&front, CONFIRM, "Confirm trade?", BoxStyle::YesNo);
        advance(&mut front, &mut clock, 9);
        assert_closed(&front);
        assert_eq!(sent(&recording), [ClientMessage::TradeAnswer { accept: true }]);
        notice(&front, "Entity 11 left the trade");
    }
}

/// A decision button's look: the roles whose image (`ui/<control>_<role>.ktx2`) the UI draws, and whether it is
/// checked.
fn decision_look(front: &mut FrontRuntime, control: &str) -> (Vec<u32>, bool) {
    let mut list = UiDrawList::default();
    front.draw_ui(&mut list);
    let roles = (0..4)
        .filter(|role| {
            let asset = format!("ui/{control}_{role}.ktx2");
            list.quads
                .iter()
                .any(|quad| quad.texture.asset_id() == Some(asset.as_str()))
        })
        .collect();
    let checked = matches!(
        &control_node(front, TRADE, control).control,
        ControlState::Button(button) if button.checked()
    );
    (roles, checked)
}

/// Both decision buttons' looks, `btn_trade_my` first.
fn decision_looks(front: &mut FrontRuntime) -> [(Vec<u32>, bool); 2] {
    ["btn_trade_my", "btn_trade_other"].map(|control| decision_look(front, control))
}

fn normal() -> [(Vec<u32>, bool); 2] {
    [(vec![0], false), (vec![0], false)]
}

/// Moves the cursor off the buttons, onto `text_id_my`, so that a button's look is not its hover (UIS-030).
fn rest_cursor(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    front.queue_input(InputEvent::CursorMoved(point(front, TRADE, "text_id_my")));
    advance(front, clock, 2);
}

/// The partner asks again and the player accepts: a second trade opens.
fn reopen(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    front.send_world(select_partner()).unwrap();
    advance(front, clock, 2);
    assert_box(front, ASKED, "Entity 11 asked Test Player", BoxStyle::YesNo);
    answer(front, clock, ASKED, BoxAnswer::Yes);
    assert!(visible(front, TRADE));
    rest_cursor(front, clock);
}

/// The replies that open one more trade the partner asks for ([reopen]).
fn again(script: WorldScript) -> WorldScript {
    script.on_send(select_partner(), invitation()).on_send(
        ClientMessage::TradeAnswer { accept: true },
        [(0, state(TradePhase::Open, false, false))],
    )
}

// UIS-030, IWN-084 (Q-2474), with two players: when A agrees, A's own button and B's partner button are disabled
// and draw their disabled image (role 3), the other two stay normal; a pending request only blocks presses and keeps
// the look; an item change clears both decisions and both buttons are normal and unchecked; the next trade opens
// with all four normal and unchecked, though B clicked the partner's toggle and both agreed before the first ended.
#[test]
fn q2474_iwn_084_an_agreement_shows_on_both_sides_until_an_item_change() {
    let agreed_then_done = [
        (0, state(TradePhase::Open, true, true)),
        (4, end(TradeReason::Done, None)),
    ];
    // A agrees, then B's item change reaches A as the partner's offer.
    let a = base()
        .on_send(select_partner(), invitation())
        .on_send(
            ClientMessage::TradeAnswer { accept: true },
            [(0, state(TradePhase::Open, false, false))],
        )
        .on_send(
            ClientMessage::TradeDecide,
            [
                (0, state(TradePhase::Open, true, false)),
                (10, offers(TradeSide::Partner, 200, 1, 0)),
            ],
        )
        .on_send(ClientMessage::TradeDecide, agreed_then_done.clone());
    let a = again(a);
    // B sees A's agreement, then changes an item.
    let b = base()
        .on_send(select_partner(), invitation())
        .on_send(
            ClientMessage::TradeAnswer { accept: true },
            [
                (0, state(TradePhase::Open, false, false)),
                (4, state(TradePhase::Open, false, true)),
            ],
        )
        .on_send(
            ClientMessage::TradeOffer {
                seq: 0,
                at: at(BAG, 1),
                serial: 200,
                count: 1,
            },
            [
                (6, offers(TradeSide::Own, 200, 1, 0)),
                (6, result(0, ItemCode::Ok)),
            ],
        )
        .on_send(ClientMessage::TradeDecide, agreed_then_done);
    let b = again(b);
    let (mut a, mut a_clock, a_sent) = open_incoming(a);
    let (mut b, mut b_clock, b_sent) = open_incoming(b);
    assert_eq!(decision_looks(&mut a), normal(), "A opens");
    assert_eq!(decision_looks(&mut b), normal(), "B opens");

    trade_click(&mut a, &mut a_clock, "btn_trade_my");
    answer(&mut a, &mut a_clock, CONFIRM, BoxAnswer::Yes);
    advance(&mut b, &mut b_clock, 6);
    assert!(control_node(&a, TRADE, "btn_trade_my").disabled);
    assert!(control_node(&b, TRADE, "btn_trade_other").disabled);
    assert_eq!(
        decision_looks(&mut a),
        [(vec![3], true), (vec![0], false)],
        "A agreed: A's own button"
    );
    assert_eq!(
        decision_looks(&mut b),
        [(vec![0], false), (vec![3], false)],
        "A agreed: B's partner button"
    );

    // B's offer waits for its reply: B's own button only ignores presses and keeps its look.
    trade_mouse(&mut b, &mut b_clock, "bag1", ButtonState::Pressed);
    trade_mouse(&mut b, &mut b_clock, "own0", ButtonState::Released);
    let mine = control_node(&b, TRADE, "btn_trade_my");
    assert!(mine.ignores_input && !mine.disabled);
    assert_eq!(
        decision_looks(&mut b),
        [(vec![0], false), (vec![3], false)],
        "B's request pending"
    );
    trade_click(&mut b, &mut b_clock, "btn_trade_my");
    assert!(b.ui.messages.focused().is_none(), "a blocked press posts nothing");
    assert_eq!(decision_look(&mut b, "btn_trade_my"), (vec![0], false));

    // The item change clears both decisions, on both sides.
    advance(&mut b, &mut b_clock, 10);
    advance(&mut a, &mut a_clock, 12);
    rest_cursor(&mut a, &mut a_clock);
    rest_cursor(&mut b, &mut b_clock);
    assert_eq!(decision_looks(&mut a), normal(), "A after the change");
    assert_eq!(decision_looks(&mut b), normal(), "B after the change");
    assert!(!control_node(&a, TRADE, "btn_trade_my").disabled);
    assert!(!control_node(&b, TRADE, "btn_trade_other").disabled);

    // B presses the partner's button, which sends nothing and only toggles; both agree and the trade completes.
    trade_click(&mut b, &mut b_clock, "btn_trade_other");
    assert_eq!(decision_look(&mut b, "btn_trade_other"), (vec![1], true));
    for (front, clock) in [(&mut a, &mut a_clock), (&mut b, &mut b_clock)] {
        trade_click(front, clock, "btn_trade_my");
        answer(front, clock, CONFIRM, BoxAnswer::Yes);
        advance(front, clock, 6);
        assert_closed(front);
        assert!(matches!(
            &control_node(front, TRADE, "btn_trade_my").control,
            ControlState::Button(button) if button.checked()
        ));
    }

    for (front, clock, who) in [(&mut a, &mut a_clock, "A"), (&mut b, &mut b_clock, "B")] {
        reopen(front, clock);
        assert_eq!(decision_looks(front), normal(), "{who}'s second trade");
    }
    assert_eq!(
        sent(&a_sent),
        [
            ClientMessage::TradeAnswer { accept: true },
            ClientMessage::TradeDecide,
            ClientMessage::TradeDecide,
            ClientMessage::TradeAnswer { accept: true },
        ]
    );
    assert_eq!(
        sent(&b_sent),
        [
            ClientMessage::TradeAnswer { accept: true },
            ClientMessage::TradeOffer {
                seq: 0,
                at: at(BAG, 1),
                serial: 200,
                count: 1,
            },
            ClientMessage::TradeDecide,
            ClientMessage::TradeAnswer { accept: true },
        ]
    );
}

// IWN-084 (Q-2474): a hide keeps a toggle's checked state (UIS-030), yet each trade opens with both buttons normal
// and unchecked, whether the last one ended by agreeing ("yes"), by "No" or by Escape on the confirmation.
#[test]
fn q2474_iwn_084_a_new_trade_opens_with_both_buttons_normal_and_unchecked() {
    for cause in ["yes", "no", "escape"] {
        let script = base()
            .on_send(select_partner(), invitation())
            .on_send(
                ClientMessage::TradeAnswer { accept: true },
                [(0, state(TradePhase::Open, false, false))],
            )
            .on_send(
                ClientMessage::TradeDecide,
                [
                    (0, state(TradePhase::Open, true, false)),
                    (2, end(TradeReason::Done, None)),
                ],
            )
            .on_send(
                ClientMessage::TradeCancel,
                [(0, end(TradeReason::Cancelled, None))],
            );
        let (mut front, mut clock, recording) = open_incoming(again(script));
        assert_eq!(decision_looks(&mut front), normal(), "{cause}: first trade");
        trade_click(&mut front, &mut clock, "btn_trade_other");
        trade_click(&mut front, &mut clock, "btn_trade_my");
        assert_eq!(
            decision_looks(&mut front),
            [(vec![1], true), (vec![1], true)],
            "{cause}: both pressed"
        );
        match cause {
            "yes" => answer(&mut front, &mut clock, CONFIRM, BoxAnswer::Yes),
            "no" => answer(&mut front, &mut clock, CONFIRM, BoxAnswer::No),
            _ => named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape),
        }
        advance(&mut front, &mut clock, 5);
        assert_closed(&front);
        for control in ["btn_trade_my", "btn_trade_other"] {
            assert!(
                matches!(
                    &control_node(&front, TRADE, control).control,
                    ControlState::Button(button) if button.checked()
                ),
                "{cause}: {control} stays checked while hidden"
            );
        }
        reopen(&mut front, &mut clock);
        assert_eq!(decision_looks(&mut front), normal(), "{cause}: second trade");
        let last = if cause == "yes" {
            ClientMessage::TradeDecide
        } else {
            ClientMessage::TradeCancel
        };
        assert_eq!(
            sent(&recording),
            [
                ClientMessage::TradeAnswer { accept: true },
                last,
                ClientMessage::TradeAnswer { accept: true },
            ],
            "{cause}"
        );
    }
}

// IWN-083 (Q-2495): `btn_gold2` is the same button as `btn_gold`: it asks the money amount and sends `MoneyMove`,
// takes no press while the request is pending (keeping its look, Q-2474), and is disabled whenever `btn_gold` is.
#[test]
fn iwn_083_q2495_the_second_coin_button_is_the_coin_button() {
    let money = ClientMessage::MoneyMove {
        seq: 0,
        from: MoneyPlace::Carried,
        to: MoneyPlace::Trade,
        amount: 15,
    };
    let script = base()
        .on_send(select_partner(), invitation())
        .on_send(
            ClientMessage::TradeAnswer { accept: true },
            [(0, state(TradePhase::Open, false, false))],
        )
        .on_send(
            money.clone(),
            [
                (
                    6,
                    ServerMessage::TradeOffers {
                        side: TradeSide::Own,
                        items: Vec::new(),
                        money: 15,
                    },
                ),
                (6, result(0, ItemCode::Ok)),
            ],
        )
        .on_send(
            ClientMessage::TradeDecide,
            [(0, state(TradePhase::Open, true, false))],
        );
    let (mut front, mut clock, recording) = open_incoming(script);
    let gold = |front: &FrontRuntime| {
        TRADE_GOLD.map(|control| {
            let node = control_node(front, TRADE, control);
            (node.disabled, node.ignores_input)
        })
    };
    assert_eq!(gold(&front), [(false, false); 2]);
    trade_click(&mut front, &mut clock, "btn_gold2");
    assert!(visible(&front, DIALOG));
    assert_eq!(
        control_node(&front, DIALOG, "edit_trade").text.as_deref(),
        Some("15")
    );
    dialog_enter(&mut front, &mut clock);
    advance(&mut front, &mut clock, 1);
    assert_eq!(sent(&recording).last(), Some(&money));
    assert_eq!(gold(&front), [(false, true); 2], "the request pending");
    trade_click(&mut front, &mut clock, "btn_gold2");
    assert!(!visible(&front, DIALOG));
    advance(&mut front, &mut clock, 10);
    assert_eq!(gold(&front), [(false, false); 2], "the reply arrived");

    trade_click(&mut front, &mut clock, "btn_trade_my");
    answer(&mut front, &mut clock, CONFIRM, BoxAnswer::Yes);
    assert_eq!(gold(&front), [(true, false); 2], "decided");
    for control in TRADE_GOLD {
        trade_click(&mut front, &mut clock, control);
        assert!(!visible(&front, DIALOG), "{control}");
    }
    assert_eq!(
        sent(&recording),
        [
            ClientMessage::TradeAnswer { accept: true },
            money,
            ClientMessage::TradeDecide,
        ]
    );
}

const TRADE_GOLD: [&str; 2] = ["btn_gold", "btn_gold2"];

/// IWN-083A (Q-2597): the item numbers the trade log tests offer beside the fixture's 100, 200 and 300, each named
/// `Item <n>`.
const LOG_ITEMS: std::ops::RangeInclusive<u32> = 1000..=1069;
const LOG: &str = "list_log";
const COLOUR_100: u32 = 0xff11_2233;
const COLOUR_200: u32 = 0xff44_5566;

/// The trade fixture with a `list_log` list, the items named `Item <n>`, a title row whose colour is
/// [COLOUR_100] for item 100 and [COLOUR_200] for item 200, and with `log` the `iwn.trade.log` key.
fn setup_log(script: WorldScript, log: bool) -> (FrontRuntime, FrameLoop, Recording) {
    let mut strings = String::from("\"items.trade.registered\" = \"{item} registered\"\n");
    let mut ids = vec![100_u32, 200, 300];
    ids.extend(LOG_ITEMS);
    for id in &ids {
        strings += &format!("\"items.log_{id}\" = \"Item {id}\"\n");
    }
    let key = if log {
        "log = { list = 'list_log', text = 'items.trade.registered' }"
    } else {
        ""
    };
    let items = format!(
        "{key}\n[tooltip]\nlines = [{{ text = '{{name}}', style = 'title', colours = [{{ when = 'id = 100', colour = {COLOUR_100} }}, {{ when = 'id = 200', colour = {COLOUR_200} }}] }}]\n"
    );
    let list = node(
        "root.children",
        LOG,
        "[10,128,240,150]",
        "kind='list'\nfont={role='default',size=12}",
    );
    setup_full(script, (true, true), (&strings, &items, &list), move |content| {
        let engine = engine_tables().unwrap();
        let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
        for id in ids {
            assert!(
                builder.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("name", format!("items.log_{id}"))
                        .with("category", "other")
                        .with("stack_max", 50_u32)
                        .with("icon", ICON)
                )
            );
        }
        content.tables.insert(
            "items".into(),
            cs_formats::table::Table::from_bytes(
                builder.finish(&cs_formats::table::NoResolver).unwrap().bytes(),
            )
            .unwrap(),
        );
    })
}

fn partner(entries: &[(u8, u32, u32)], money: u64) -> ServerMessage {
    ServerMessage::TradeOffers {
        side: TradeSide::Partner,
        items: entries
            .iter()
            .map(|&(index, item, count)| TradeEntry {
                index,
                inst: stack(item, count),
            })
            .collect(),
        money,
    }
}

/// The log list's rows (text and spans) and its first shown row; every row is in the list's text colour.
/// Each log row's text and spans, and the list's first shown row.
type LogRows = (Vec<(String, Vec<RowSpan>)>, usize);

fn log_rows(front: &FrontRuntime) -> Option<LogRows> {
    let ControlState::List(list) = &control_node(front, TRADE, LOG).control else {
        return None;
    };
    assert!(list.rows().iter().all(|row| row.colour == INHERIT_COLOUR));
    let spans = |index| list.row_spans().get(index).cloned().unwrap_or_default();
    Some((
        list.rows()
            .iter()
            .enumerate()
            .map(|(index, row)| (row.text.clone(), spans(index)))
            .collect(),
        list.first_row(),
    ))
}

fn step(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(ClientMessage::Emote { action }).unwrap();
    advance(front, clock, 3);
}

// T-IWN-09A (IWN-083A): a partner's item and a second one each add a line, the item's name in the colour of its
// tooltip's name line (none: the list's colour); a grown stack, money and the own offers add none; a swap adds a second
// line and the first stays; two items in one message add theirs in cell order; an emptied cell adds none. The list
// follows its newest line, keeps the newest 64 lines, and is empty when the trade closes and in the next trade.
#[test]
fn t_iwn_09a_the_partners_items_fill_the_log_in_their_colours() {
    let emote = |action| ClientMessage::Emote { action };
    let mut many: Vec<_> = (1002..=1069)
        .map(|item| (0, partner(&[(0, item, 1)], 90)))
        .collect();
    many.insert(0, (0, partner(&[(0, 1001, 1)], 90)));
    let script = base()
        .on_send(emote(1), [(0, state(TradePhase::Open, false, false))])
        .on_send(emote(2), [(0, partner(&[(0, 100, 5)], 0))])
        .on_send(emote(3), [(0, partner(&[(0, 100, 5), (1, 200, 1)], 0))])
        .on_send(emote(4), [(0, partner(&[(0, 100, 7), (1, 200, 1)], 0))])
        .on_send(emote(5), [(0, partner(&[(0, 100, 7), (1, 300, 1)], 40))])
        .on_send(emote(6), [(0, partner(&[(0, 100, 7), (1, 300, 1)], 90))])
        .on_send(emote(7), [(0, offers(TradeSide::Own, 100, 1, 0))])
        .on_send(
            emote(8),
            [(
                0,
                partner(&[(0, 100, 7), (1, 300, 1), (3, 1001, 1), (2, 1000, 1)], 90),
            )],
        )
        .on_send(emote(9), [(0, partner(&[(0, 100, 7)], 90))])
        .on_send(emote(10), many)
        .on_send(emote(11), [(0, end(TradeReason::Cancelled, None))])
        .on_send(emote(12), [(0, state(TradePhase::Open, false, false))]);
    let (mut front, mut clock, _) = setup_log(script, true);
    advance(&mut front, &mut clock, 2);
    // The item's name in its colour, the rest in the list's; without a colour, the whole line in the list's.
    let line = |item: u32, colour: Option<u32>| {
        let spans = colour.map_or_else(Vec::new, |colour| {
            vec![
                RowSpan {
                    text: format!("Item {item}"),
                    colour: Some(colour),
                },
                RowSpan {
                    text: " registered".into(),
                    colour: None,
                },
            ]
        });
        (format!("Item {item} registered"), spans)
    };

    step(&mut front, &mut clock, 1);
    assert!(visible(&front, TRADE));
    assert_eq!(log_rows(&front).unwrap().0, []);
    // The engine draws the log's lines centred.
    let ControlState::List(list) = &control_node(&front, TRADE, LOG).control else {
        panic!("{LOG} is a list");
    };
    assert_eq!(list.align, cs_formats::layout::HorizontalAlign::Centre);
    step(&mut front, &mut clock, 2);
    step(&mut front, &mut clock, 3);
    let two = [line(100, Some(COLOUR_100)), line(200, Some(COLOUR_200))];
    assert_eq!(log_rows(&front).unwrap().0, two);
    // A grown stack, money and the own offers add nothing.
    step(&mut front, &mut clock, 4);
    assert_eq!(log_rows(&front).unwrap().0, two);
    // The swap: item 200 leaves cell 1 and its line stays; item 300 adds the second.
    step(&mut front, &mut clock, 5);
    let three = [
        line(100, Some(COLOUR_100)),
        line(200, Some(COLOUR_200)),
        line(300, None),
    ];
    let (rows, first_three) = log_rows(&front).unwrap();
    assert_eq!(rows, three);
    for action in [6, 7] {
        step(&mut front, &mut clock, action);
        assert_eq!(log_rows(&front).unwrap().0, three, "step {action}");
    }
    // Two items in one message, in cell order; the list scrolls by the two new lines.
    step(&mut front, &mut clock, 8);
    let (rows, first_five) = log_rows(&front).unwrap();
    assert_eq!(rows[3..], [line(1000, None), line(1001, None)]);
    assert!(first_three > 0, "three lines do not fit the list");
    assert_eq!(first_five, first_three + 2);
    step(&mut front, &mut clock, 9);
    assert_eq!(log_rows(&front).unwrap().0.len(), 5);
    // 69 more lines: the newest 64 stay.
    step(&mut front, &mut clock, 10);
    let (rows, first) = log_rows(&front).unwrap();
    assert_eq!(rows.len(), 64);
    assert_eq!(rows[0], line(1006, None));
    assert_eq!(rows[63], line(1069, None));
    assert_eq!(first, first_five + 64 - 5);
    // Closing empties the list, and the next trade starts empty.
    step(&mut front, &mut clock, 11);
    assert_eq!(log_rows(&front).unwrap().0, []);
    step(&mut front, &mut clock, 12);
    assert!(visible(&front, TRADE));
    assert_eq!(log_rows(&front).unwrap().0, []);
}

// T-IWN-09A (IWN-083A): without `iwn.trade.log` the layout's list stays as it is when the partner puts items in.
#[test]
fn t_iwn_09a_without_the_key_the_list_is_left_alone() {
    let emote = |action| ClientMessage::Emote { action };
    let script = base()
        .on_send(emote(1), [(0, state(TradePhase::Open, false, false))])
        .on_send(emote(2), [(0, partner(&[(0, 100, 5), (1, 200, 1)], 0))]);
    let (mut front, mut clock, _) = setup_log(script, false);
    advance(&mut front, &mut clock, 2);
    step(&mut front, &mut clock, 1);
    assert!(visible(&front, TRADE));
    let id = front.ui.windows.named_window(TRADE).unwrap();
    let list = control(&front, TRADE, LOG);
    if let Some(node) = front
        .ui
        .windows
        .window_mut(id)
        .and_then(|window| window.tree.node_mut(list))
        && let ControlState::List(state) = &mut node.control
    {
        state.set_rows(vec![Row::new("Authored")]);
    }
    step(&mut front, &mut clock, 2);
    assert_eq!(
        log_rows(&front).unwrap(),
        (vec![("Authored".to_owned(), Vec::new())], 0)
    );
}
