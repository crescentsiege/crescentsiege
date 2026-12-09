use super::*;
use cs_client::session::messages::{ServiceAction, ServiceInput, ServiceItem};

const SERVICE: &str = "familiar_service";
const NPC: u32 = 73;
const SERVICE_ID: u16 = 4;
const TEXT: &str = "kind='text'\nfont={role='default',size=12}";
const SETTINGS: &str = r#"
[iwn.services.fixture]
cells = [{role=0,controls=['target']}, {role=1,controls=['first','second']}, {role='result',controls=['result']}]
roulette = { '100' = [100, 501, 502] }
prompts = {idle='items.service.idle', staged='items.service.staged', rolling='items.service.rolling'}

[hotkeys.window]
layouts = [
    {slots=['slot_a','slot_b'], icons=[], names=[], counts=['count_a','count_b'], page='page_a',group='layout_a'},
    {slots=['slot_a','slot_b'], icons=[], names=[], counts=['count_a','count_b'], page='page_a',group='layout_b'}
]
"#;

pub(super) fn register(source: &mut cs_profile::MemorySource, registry: &mut String) {
    for (name, place) in [(SERVICE, "left"), ("hotkeys", "top-left")] {
        let asset = format!("ui/{name}-test.cslayout");
        *registry += &format!("[{name}]\nlayout='{asset}'\nplace={{anchor={{edge='{place}'}}}}\n");
        source.insert(asset, layout::write(&layout_source("[0,0,160,170]", "")).unwrap());
    }
    companion_table(
        source,
        "item_services",
        &format!(
            r#"
[[row]]
id = {SERVICE_ID}
key = "fixture"
window = "{SERVICE}"
preview = true
inputs = [
    {{ role = 0, key = "target", slots = 1, required = 1, accept = "number = 100" }},
    {{ role = 1, key = "materials", slots = 2, required = 1, accept = "number in [501,502,503]", one_per_place = false, count = 2, same_divisor = 100, same_modulus = 2, limit_when = "number = 501", limit_max = 1 }},
]
outcomes = [
    {{ id = 1, key = "success", animation = "success", text = "items.service.success" }},
    {{ id = 2, key = "failure", animation = "failure" }},
    {{ id = 3, key = "none", animation = "none" }},
]
"#
        ),
    );
}

pub(super) fn configure(content: &mut FrontContent) {
    let mut controls = String::new();
    let area = "kind='area'\narea_kind='fixture_service'";
    for (name, rect, kind) in [
        (
            "a_slot_0",
            "[10,100,28,118]",
            "kind='area'\narea_kind='fixture_copy'",
        ),
        (
            "a_slot_1",
            "[30,100,48,118]",
            "kind='area'\narea_kind='fixture_copy'",
        ),
        (
            "a_slot_2",
            "[50,100,68,118]",
            "kind='area'\narea_kind='fixture_copy'",
        ),
        (
            "a_slot_3",
            "[70,100,88,118]",
            "kind='area'\narea_kind='fixture_copy'",
        ),
        ("s_count_10", "[10,100,28,118]", TEXT),
        ("target", "[10,18,28,36]", area),
        ("first", "[40,18,58,36]", area),
        ("second", "[60,18,78,36]", area),
        ("result", "[90,18,108,36]", area),
        ("btn_review", "[5,125,26,145]", "kind='button'"),
        ("btn_ok", "[30,125,51,145]", "kind='button'"),
        ("btn_cancel", "[55,125,76,145]", "kind='button'"),
        ("btn_start", "[80,125,101,145]", "kind='button'"),
        ("btn_stop", "[105,125,126,145]", "kind='button'"),
        ("btn_close", "[130,125,151,145]", "kind='button'"),
        ("text_gold", "[10,70,100,92]", TEXT),
        ("text_prompt", "[10,48,140,60]", TEXT),
        ("text_prompt_sub", "[10,60,140,70]", TEXT),
        (
            "img_cover_01",
            "[90,0,108,25]",
            "kind='image'\ntexture='icons/test-top.ktx2'\nuv=[0,0,1,1]",
        ),
        (
            "img_cover_02",
            "[90,25,108,50]",
            "kind='image'\ntexture='icons/test-bottom.ktx2'\nuv=[0,0,1,1]",
        ),
        (
            "img_s_load_0",
            "[90,0,108,50]",
            "kind='image'\ntexture='icons/test-frame-a.ktx2'",
        ),
        (
            "img_s_load_1",
            "[90,0,108,50]",
            "kind='image'\ntexture='icons/test-frame-b.ktx2'",
        ),
        (
            "img_f_load_0",
            "[90,0,108,50]",
            "kind='image'\ntexture='icons/test-frame-f.ktx2'",
        ),
    ] {
        controls += &node("root.children", name, rect, kind);
    }
    content.layouts.insert(
        format!("ui/{SERVICE}-test.cslayout"),
        layout_source("[0,0,160,170]", &controls),
    );

    let mut controls = String::new();
    for group in ["layout_a", "layout_b"] {
        controls += &node("root.children", group, "[0,0,140,55]", "kind=\'window\'");
        for (name, rect, kind) in [
            ("slot_a", "[10,5,30,25]", area),
            ("slot_b", "[40,5,60,25]", area),
            ("count_a", "[10,5,30,25]", TEXT),
            ("count_b", "[40,5,60,25]", TEXT),
            ("page_a", "[75,5,95,25]", TEXT),
        ] {
            controls += &node("root.children.children", name, rect, kind);
        }
    }
    content.layouts.insert(
        "ui/hotkeys-test.cslayout".into(),
        layout_source("[0,0,140,55]", &controls),
    );

    let engine = engine_tables().unwrap();
    let mut builder = cs_formats::table::TableBuilder::new(engine.get("items").unwrap());
    for (id, icon, skill, max) in [
        (100_u32, ICON, None, 50_u32),
        (501, "icons/test-material-a.ktx2", None, 50),
        (502, "icons/test-material-b.ktx2", None, 50),
        (503, "icons/test-item-skill.ktx2", Some(17_u32), 1),
        (504, "icons/test-ground-item.ktx2", Some(18_u32), 1),
        (505, "icons/test-item-skill.ktx2", Some(19_u32), 1),
        (506, "icons/test-item-skill.ktx2", Some(99_u32), 1),
    ] {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("name", "items.fixture")
            .with("category", "other")
            .with("stack_max", max)
            .with("icon", icon);
        if let Some(skill) = skill {
            row = row.with("use_skill", skill);
        }
        assert!(builder.push_row(row));
    }
    content.tables.insert(
        "items".into(),
        cs_formats::table::Table::from_bytes(builder.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
    content.tables.insert(
        "skills".into(),
        make_table(
            &[
                ("item", "type='u32'\nnullable=true"),
                ("aim", "type='string'\nmax_len=16"),
                ("range_mode", "type='string'\nnullable=true\nmax_len=16"),
                ("name", "type='text'\nnullable=true"),
                ("flags", "type='flags'\nvalues=['extendable']\ndefault=[]"),
            ],
            vec![
                RowInput::new(())
                    .with("id", 17_u32)
                    .with("item", 501_u32)
                    .with("aim", "self"),
                RowInput::new(())
                    .with("id", 18_u32)
                    .with("aim", "ground")
                    .with("range_mode", "unlimited"),
                RowInput::new(())
                    .with("id", 19_u32)
                    .with("aim", "own_status")
                    .with("name", "skills.fixture"),
                RowInput::new(())
                    .with("id", 20_u32)
                    .with("aim", "self")
                    .with("flags", vec!["extendable"]),
            ],
        ),
    );
}

fn make_table(schema: &[(&str, &str)], rows: Vec<RowInput<()>>) -> cs_formats::table::Table {
    let mut fields = "[[column]]\nname='id'\ntype='u32'\nkey=true\n".to_owned();
    for (name, ty) in schema {
        fields += &format!("[[column]]\nname='{name}'\n{ty}\n");
    }
    fixture_entity_table(&fields, rows)
}

fn click_at(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, id: &str, button: MouseButton) {
    let at = point(front, window, id);
    mouse(front, clock, button, ButtonState::Pressed, at);
    mouse(front, clock, button, ButtonState::Released, at);
}

fn drag_between(front: &mut FrontRuntime, clock: &mut FrameLoop, from: (&str, &str), to: (&str, &str)) {
    let start = point(front, from.0, from.1);
    let end = point(front, to.0, to.1);
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, start);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, end);
}

fn run_frames(front: &mut FrontRuntime, clock: &mut FrameLoop, count: usize) {
    for _ in 0..count {
        clock.run(front);
    }
}

fn visible(front: &FrontRuntime, window: &str, id: &str) -> bool {
    window_tree(front, window).is_visible(control(front, window, id))
}

fn count_text(front: &FrontRuntime, window: &str, ids: &[&str]) -> String {
    let tree = window_tree(front, window);
    tree.find(ids.iter().copied())
        .and_then(|id| tree.node(id))
        .and_then(|node| node.text.clone())
        .unwrap_or_default()
}

fn draw(front: &mut FrontRuntime) -> UiDrawList {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw
}

fn roulette_icon(front: &mut FrontRuntime, rect: [i32; 4]) -> Option<String> {
    draw(front)
        .quads
        .iter()
        .find(|quad| {
            quad.rect == rect.map(|n| n as f32) && matches!(quad.texture, UiTexture::MappedAsset { .. })
        })
        .and_then(|quad| quad.texture.asset_id())
        .map(str::to_owned)
}

fn service_request(seq: u16, action: ServiceAction) -> ClientMessage {
    ClientMessage::ServiceRequest {
        seq,
        npc: NPC,
        service: SERVICE_ID,
        action,
        inputs: vec![
            ServiceInput {
                role: 0,
                pos: at(BAG, 0),
                serial: 100,
                count: 1,
            },
            ServiceInput {
                role: 1,
                pos: at(BAG, 1),
                serial: 501,
                count: 2,
            },
        ],
        text: None,
    }
}

fn stage(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    click_at(front, clock, SERVICE, "a_slot_0", MouseButton::Right);
    drag_between(front, clock, (SERVICE, "a_slot_1"), (SERVICE, "first"));
}

fn service_result(seq: u16, action: ServiceAction, code: ItemCode, outcome: u8) -> ServerMessage {
    ServerMessage::ServiceResult {
        seq,
        service: SERVICE_ID,
        action,
        code,
        outcome,
        detail: None,
        result: (code == ItemCode::Ok).then(|| ServiceItem {
            pos: (action == ServiceAction::Perform).then(|| at(BAG, 0)),
            inst: stack(502, 1),
        }),
    }
}

fn item_messages(log: &Recording) -> Vec<ClientMessage> {
    log.messages()
        .into_iter()
        .filter_map(|entry| match entry.message {
            message @ (ClientMessage::ServiceRequest { .. } | ClientMessage::ItemUse { .. }) => Some(message),
            _ => None,
        })
        .collect()
}

#[test]
fn t_iwn_088_service_ignores_escape_and_keeps_staged_items() {
    use cs_platform::input::NamedKey;
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                1250,
                0,
                100,
                vec![(at(BAG, 0), stack(100, 5)), (at(BAG, 1), stack(501, 6))],
            ),
        )
        .at(
            0,
            ServerMessage::ServiceOpen {
                npc: NPC,
                service: SERVICE_ID,
            },
        );
    let (mut front, mut clock, log) = start_with(script, false, SETTINGS, "0.05");
    let showing = |front: &FrontRuntime| {
        front
            .ui
            .windows
            .named_window(SERVICE)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    };
    run_until(&mut front, &mut clock, showing);
    stage(&mut front, &mut clock);
    assert_eq!(
        count_text(&front, SERVICE, &["text_prompt_sub"]),
        "Materials ready"
    );
    ignore_window_escape(&mut front, SERVICE);
    let close = ClientMessage::NpcWindowClose {
        npc: NPC,
        window: NpcWindow::Service,
        code: None,
        detail: None,
    };
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(showing(&front));
    assert_eq!(
        count_text(&front, SERVICE, &["text_prompt_sub"]),
        "Materials ready"
    );
    assert_eq!(logged(&log, &close), 0);

    click_at(&mut front, &mut clock, SERVICE, "btn_close", MouseButton::Left);
    assert!(!showing(&front));
    assert_eq!(logged(&log, &close), 1);
}

#[test]
fn t_iwn_10_service_at_sixty_frames() {
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                1250,
                0,
                100,
                vec![
                    (at(BAG, 0), stack(100, 5)),
                    (at(BAG, 1), stack(501, 6)),
                    (at(BAG, 2), stack(502, 6)),
                    (at(BAG, 3), stack(503, 6)),
                ],
            ),
        )
        .at(
            0,
            ServerMessage::ServiceOpen {
                npc: NPC,
                service: SERVICE_ID,
            },
        )
        .on_send(
            service_request(0, ServiceAction::Preview),
            [(0, service_result(0, ServiceAction::Preview, ItemCode::Ok, 3))],
        )
        .on_send(
            service_request(1, ServiceAction::Perform),
            [
                (
                    0,
                    ServerMessage::InventoryUpdate {
                        changes: vec![SlotChange {
                            pos: at(BAG, 0),
                            inst: Some(stack(502, 1)),
                        }],
                        money: Some(1200),
                        weight: None,
                        areas: None,
                        notice: None,
                        reason: InventoryReason::Service,
                    },
                ),
                (0, service_result(1, ServiceAction::Perform, ItemCode::Ok, 1)),
            ],
        );
    let (mut front, mut clock, log) = start_with(script, false, SETTINGS, "0.016666667");
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .named_window(SERVICE)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    });
    assert_eq!(count_text(&front, SERVICE, &["text_gold"]), "1,250");
    assert_eq!(count_text(&front, SERVICE, &["text_prompt"]), "Choose materials");
    drag_between(&mut front, &mut clock, (SERVICE, "a_slot_0"), (SERVICE, "result"));
    assert_eq!(count_text(&front, SERVICE, &["s_count_10"]), "5");
    stage(&mut front, &mut clock);
    assert_eq!(
        count_text(&front, SERVICE, &["text_prompt_sub"]),
        "Materials ready"
    );
    assert_eq!(count_text(&front, SERVICE, &["s_count_10"]), "4");
    assert_eq!(item_core(&front).copy.slots.get(&(BAG, 0)).unwrap().count, 5);
    for source in ["a_slot_1", "a_slot_2", "a_slot_0"] {
        // Same, limit, and one-per-place checks each reject a second unit.
        drag_between(&mut front, &mut clock, (SERVICE, source), (SERVICE, "second"));
    }
    click_at(&mut front, &mut clock, SERVICE, "btn_review", MouseButton::Left);
    run_frames(&mut front, &mut clock, 5);
    assert_eq!(
        item_messages(&log),
        vec![service_request(0, ServiceAction::Preview)]
    );
    assert!(!visible(&front, SERVICE, "img_cover_01"));

    click_at(&mut front, &mut clock, SERVICE, "btn_start", MouseButton::Left);
    assert_eq!(count_text(&front, SERVICE, &["text_prompt"]), "Rolling");
    // The spin draws from the HUD presentation stream (ENG-100); the session's seed is 0 and nothing
    // else has drawn from that stream yet.
    let mut random = cs_world::effects::random::Pcg32::new(0, cs_world::effects::random::streams::HUD);
    let result_rect = window_tree(&front, SERVICE)
        .node(control(&front, SERVICE, "result"))
        .unwrap()
        .rect;
    let assets = [ICON, "icons/test-material-a.ktx2", "icons/test-material-b.ktx2"];
    for frame in 0..12 {
        if frame % 3 == 0 {
            random.integer(1);
        }
        let expected = (frame % 3 == 0).then(|| assets.get(random.integer(3) as usize).copied().unwrap());
        if let Some(expected) = expected {
            assert_eq!(
                roulette_icon(&mut front, result_rect).as_deref(),
                Some(expected),
                "roulette frame {frame}"
            );
        }
        let before = roulette_icon(&mut front, result_rect);
        clock.run(&mut front);
        if frame % 3 != 2 {
            assert_eq!(
                roulette_icon(&mut front, result_rect),
                before,
                "roulette frame {frame}"
            );
        }
    }
    click_at(&mut front, &mut clock, SERVICE, "btn_stop", MouseButton::Left);
    assert!(visible(&front, SERVICE, "img_cover_01"));
    run_until(&mut front, &mut clock, |front| {
        visible(front, SERVICE, "img_s_load_0")
    });
    assert_eq!(
        item_messages(&log),
        vec![
            service_request(0, ServiceAction::Preview),
            service_request(1, ServiceAction::Perform)
        ]
    );
    for frame in 0..39 {
        assert_eq!(
            visible(&front, SERVICE, "img_s_load_0"),
            frame < 6,
            "frame {frame}"
        );
        assert_eq!(
            visible(&front, SERVICE, "img_s_load_1"),
            (6..12).contains(&frame),
            "frame {frame}"
        );
        assert!(visible(&front, SERVICE, "img_cover_01"), "frame {frame}");
        if frame >= 12 {
            let step = (frame - 12) / 3 + 1;
            let draw = draw(&mut front);
            let cover = draw
                .quads
                .iter()
                .find(|quad| quad.texture.asset_id() == Some("icons/test-top.ktx2"))
                .unwrap();
            assert!((cover.rect[3] - cover.rect[1] - (25.0 - 2.5 * step as f32)).abs() < 0.01);
            assert!((cover.uv[3] - (1.0 - 0.1 * step as f32)).abs() < 0.001);
        }
        clock.run(&mut front);
    }
    assert!(!visible(&front, SERVICE, "img_cover_01"));
    assert_eq!(
        roulette_icon(&mut front, result_rect).as_deref(),
        Some("icons/test-material-b.ktx2")
    );
    let copy_rect = window_tree(&front, SERVICE)
        .node(control(&front, SERVICE, "a_slot_0"))
        .unwrap()
        .rect;
    assert!(roulette_icon(&mut front, copy_rect).is_none());
    click_at(&mut front, &mut clock, SERVICE, "text_gold", MouseButton::Left);
    assert!(roulette_icon(&mut front, result_rect).is_none());
    assert_eq!(
        roulette_icon(&mut front, copy_rect).as_deref(),
        Some("icons/test-material-b.ktx2")
    );
    assert_eq!(count_text(&front, SERVICE, &["text_gold"]), "1,200");
    assert_eq!(
        count_text(&front, SERVICE, &["text_prompt_sub"]),
        "Service complete"
    );
    click_at(&mut front, &mut clock, SERVICE, "btn_cancel", MouseButton::Left);
    assert_eq!(count_text(&front, SERVICE, &["text_prompt"]), "Choose materials");
}

#[test]
fn t_iwn_10_each_service_failure_resets() {
    let codes = [
        ItemCode::Stale,
        ItemCode::Busy,
        ItemCode::NotAllowed,
        ItemCode::Requirements,
        ItemCode::TooHeavy,
        ItemCode::NoSpace,
        ItemCode::StackLimit,
        ItemCode::NotEnoughMoney,
        ItemCode::MoneyLimit,
        ItemCode::TooFar,
        ItemCode::Dead,
        ItemCode::Trading,
        ItemCode::Cooldown,
        ItemCode::WrongState,
        ItemCode::NoTarget,
        ItemCode::PriceChanged,
        ItemCode::Declined,
        ItemCode::Failed,
        ItemCode::Unavailable,
        ItemCode::Other,
        ItemCode::Unknown(34),
    ];
    let mut script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                3,
                0,
                100,
                vec![(at(BAG, 0), stack(100, 5)), (at(BAG, 1), stack(501, 6))],
            ),
        )
        .at(
            0,
            ServerMessage::ServiceOpen {
                npc: NPC,
                service: SERVICE_ID,
            },
        );
    for (seq, code) in (0..).zip(codes) {
        script = script.on_send(
            service_request(seq, ServiceAction::Perform),
            [(0, service_result(seq, ServiceAction::Perform, code, 0))],
        );
    }
    let settings = SETTINGS.replace("roulette = { '100' = [100, 501, 502] }", "");
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    for (seq, code) in (0..).zip(codes) {
        stage(&mut front, &mut clock);
        assert_eq!(count_text(&front, SERVICE, &["s_count_10"]), "4", "{code:?}");
        click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
        run_frames(&mut front, &mut clock, 9);
        assert_eq!(
            item_messages(&log).last(),
            Some(&service_request(seq, ServiceAction::Perform))
        );
        assert_eq!(count_text(&front, SERVICE, &["s_count_10"]), "5", "{code:?}");
        assert!(!visible(&front, SERVICE, "img_cover_01"), "{code:?}");
    }
}

fn item_use(seq: u16, index: u16, serial: u64) -> ClientMessage {
    ClientMessage::ItemUse {
        seq,
        at: at(BAG, index),
        serial,
        target: None,
        point: None,
        status: None,
    }
}

fn stock_removed(changes: &[u16]) -> ServerMessage {
    ServerMessage::InventoryUpdate {
        changes: changes
            .iter()
            .map(|&index| SlotChange {
                pos: at(BAG, index),
                inst: None,
            })
            .collect(),
        money: None,
        weight: None,
        areas: None,
        notice: None,
        reason: InventoryReason::Use,
    }
}

fn hotkey_point(front: &FrontRuntime, slot: &str) -> CursorPosition {
    let tree = window_tree(front, "hotkeys");
    let [l, t, r, b] = tree.node(tree.find(["layout_a", slot]).unwrap()).unwrap().rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn put_on_bar(front: &mut FrontRuntime, clock: &mut FrameLoop, inventory_cell: &str, slot: &str) {
    let at = hotkey_point(front, slot);
    press(front, clock, inventory_cell);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, at);
}

#[test]
fn t_iwn_11_item_counts_use_and_disabled_look() {
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![
                    (at(BAG, 0), stack(100, 3)),
                    (at(BAG, 1), stack(100, 6)),
                    (at(WORN, 0), stack(100, 99)),
                ],
            ),
        )
        .on_send(
            item_use(0, 0, 100),
            [
                (0, stock_removed(&[0])),
                (
                    0,
                    ServerMessage::ItemResult {
                        seq: 0,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
            ],
        )
        .on_send(
            item_use(1, 1, 100),
            [
                (0, stock_removed(&[1])),
                (
                    0,
                    ServerMessage::ItemResult {
                        seq: 1,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
            ],
        );
    let settings = format!("{SETTINGS}\n[hotkeys]\nshared_cooldown=0.7\n");
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    let slot = hotkey_point(&front, "slot_a");
    put_on_bar(&mut front, &mut clock, "bag1", "slot_a");
    assert_eq!(count_text(&front, "hotkeys", &["layout_a", "count_a"]), "9");
    let tree = window_tree(&front, "hotkeys");
    let count = tree
        .find(["layout_a", "count_a"])
        .and_then(|id| tree.node(id))
        .unwrap();
    assert!(
        matches!(&count.control, cs_ui::controls::ControlState::Text(state)
        if state.effect_offsets == Some(&[[1.0, 1.0], [2.0, 2.0]]))
    );

    key(&mut front, KeyCode::Digit1, true);
    clock.run(&mut front);
    key(&mut front, KeyCode::Digit1, false);
    run_frames(&mut front, &mut clock, 3);
    assert_eq!(item_messages(&log), vec![item_use(0, 0, 100)]);
    assert_eq!(count_text(&front, "hotkeys", &["layout_a", "count_a"]), "6");
    key(&mut front, KeyCode::Digit1, true);
    clock.run(&mut front);
    key(&mut front, KeyCode::Digit1, false);
    run_frames(&mut front, &mut clock, 15);
    assert_eq!(
        item_messages(&log).len(),
        1,
        "shared cooldown rejected the immediate repeat"
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        slot,
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        slot,
    );
    run_frames(&mut front, &mut clock, 3);
    assert_eq!(item_messages(&log).last(), Some(&item_use(1, 1, 100)));
    assert!(count_text(&front, "hotkeys", &["layout_a", "count_a"]).is_empty());
    assert!(
        draw(&mut front)
            .quads
            .iter()
            .any(|quad| quad.colour == 0xa0282828)
    );
}

#[test]
fn t_iwn_11_use_skill_handoff_first_count_and_mirroring() {
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![
                    (at(BAG, 0), stack(503, 1)),
                    (at(BAG, 1), stack(501, 3)),
                    (at(BAG, 2), stack(501, 8)),
                    (at(BAG, 3), stack(506, 1)),
                ],
            ),
        )
        .on_send(
            item_use(0, 0, 503),
            [
                (0, stock_removed(&[1, 2])),
                (
                    0,
                    ServerMessage::ItemResult {
                        seq: 0,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
            ],
        );
    let settings = format!(
        "{SETTINGS}\n[[iwn.inventory.right_click]]\nwhen='area = 1 & use_skill != null'\naction='hotkey'\n[hotkeys]\nitem_mode='use_skill'\ncount_mode='first'\nmirror_layouts=true\n"
    );
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    right(&mut front, &mut clock, "bag3");
    right(&mut front, &mut clock, "bag0");
    assert_eq!(count_text(&front, "hotkeys", &["layout_a", "count_a"]), "3");
    let saved = front
        .settings_store()
        .effective("state.hotkeys")
        .unwrap()
        .value
        .as_array()
        .unwrap();
    assert_eq!(saved.len(), 2, "the assignment was saved in both layouts");
    key(&mut front, KeyCode::Digit1, true);
    clock.run(&mut front);
    key(&mut front, KeyCode::Digit1, false);
    run_frames(&mut front, &mut clock, 3);
    assert_eq!(item_messages(&log), vec![item_use(0, 0, 503)]);
    // SKC-045, Q-1568: the use took every 501, skill 17's item cost, but an item slot's light check skips
    // `item` as the item use does, so the slot stays lit.
    assert!(
        !draw(&mut front)
            .quads
            .iter()
            .any(|quad| quad.colour == 0xa0282828)
    );
}

// SKC-045, IWN-092: an item slot whose item names a skill greys by the skill's light check, `state` included,
// and is re-checked when the own entity's state bits change.
#[test]
fn skc_045_item_skill_slot_greys_while_the_player_is_stunned() {
    use cs_client::session::messages::state_bits::STUNNED;
    let state = |state| ServerMessage::EntityState {
        id: OWN,
        state,
        hp_pct: 100,
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![(at(BAG, 0), stack(503, 1)), (at(BAG, 1), stack(501, 3))],
            ),
        )
        .on_send(ClientMessage::Emote { action: 1 }, [(0, state(STUNNED))])
        .on_send(ClientMessage::Emote { action: 2 }, [(0, state(0))]);
    let settings = format!(
        "{SETTINGS}\n[[iwn.inventory.right_click]]\nwhen='area = 1 & use_skill != null'\naction='hotkey'\n[hotkeys]\nitem_mode='use_skill'\n"
    );
    let (mut front, mut clock, _log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    right(&mut front, &mut clock, "bag0");
    let greyed = |front: &mut FrontRuntime| draw(front).quads.iter().any(|quad| quad.colour == 0xa0282828);
    assert!(!greyed(&mut front), "skill 17 passes its light check");
    for (action, expected) in [(1, true), (2, false)] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        run_frames(&mut front, &mut clock, 3);
        assert_eq!(greyed(&mut front), expected, "emote {action}");
    }
}

#[test]
fn t_iwn_11_zone_restrictions_and_move_reply_recheck() {
    let move_item = ClientMessage::ItemMove {
        seq: 1,
        from: at(BAG, 1),
        to: at(BAG, 2),
        serial: 501,
        count: 0,
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![(at(BAG, 0), stack(100, 3)), (at(BAG, 1), stack(501, 6))],
            ),
        )
        .on_send(
            item_use(0, 0, 100),
            [
                (0, stock_removed(&[0])),
                (
                    0,
                    ServerMessage::ItemResult {
                        seq: 0,
                        code: ItemCode::Ok,
                        detail: None,
                    },
                ),
            ],
        )
        .on_send(
            move_item.clone(),
            [(
                0,
                ServerMessage::ItemResult {
                    seq: 1,
                    code: ItemCode::NotAllowed,
                    detail: None,
                },
            )],
        );
    let settings = format!(
        "{SETTINGS}\n[hotkeys]\nrecheck='move_reply'\nzone_rules=[{{when='number = 501', zones=[65535]}}]\n"
    );
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    put_on_bar(&mut front, &mut clock, "bag1", "slot_a");
    assert!(count_text(&front, "hotkeys", &["layout_a", "count_a"]).is_empty());
    put_on_bar(&mut front, &mut clock, "bag0", "slot_a");
    assert_eq!(count_text(&front, "hotkeys", &["layout_a", "count_a"]), "3");
    key(&mut front, KeyCode::Digit1, true);
    clock.run(&mut front);
    key(&mut front, KeyCode::Digit1, false);
    run_frames(&mut front, &mut clock, 5);
    assert_eq!(item_messages(&log), vec![item_use(0, 0, 100)]);
    assert!(count_text(&front, "hotkeys", &["layout_a", "count_a"]).is_empty());
    assert!(
        !draw(&mut front)
            .quads
            .iter()
            .any(|quad| quad.colour == 0xa0282828)
    );
    drag_between(
        &mut front,
        &mut clock,
        ("inventory", "bag1"),
        ("inventory", "bag2"),
    );
    run_frames(&mut front, &mut clock, 5);
    assert!(log.messages().iter().any(|entry| entry.message == move_item));
    assert!(
        draw(&mut front)
            .quads
            .iter()
            .any(|quad| quad.colour == 0xa0282828)
    );
}

#[test]
fn t_iwn_11_item_use_waits_for_the_fixed_ground_point() {
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(504, 1))]));
    let (mut front, mut clock, log) = start_with(script, false, SETTINGS, "0.05");
    let mut picks = PickFixture::default();
    open(&mut front, &mut clock);
    put_on_bar(&mut front, &mut clock, "bag0", "slot_a");
    key(&mut front, KeyCode::Digit1, true);
    target_step(&mut front, &mut clock, &mut picks);
    key(&mut front, KeyCode::Digit1, false);
    assert!(front.ground_aim().is_some());
    assert!(item_messages(&log).is_empty());
    front.queue_input(InputEvent::CursorMoved(cs_platform::input::CursorPosition {
        x: 730.0,
        y: 400.0,
    }));
    target_step(&mut front, &mut clock, &mut picks);
    mouse_target(
        &mut front,
        &mut clock,
        &mut picks,
        MouseButton::Left,
        ButtonState::Pressed,
        730.0,
    );
    let aim = front.ground_aim().unwrap();
    assert!(aim.fixed_at.is_some());
    let fixed = aim.point.unwrap().to_array();
    target_step(&mut front, &mut clock, &mut picks);
    assert_eq!(
        item_messages(&log),
        vec![ClientMessage::ItemUse {
            seq: 1,
            at: at(BAG, 0),
            serial: 504,
            target: None,
            point: Some(fixed),
            status: None,
        }]
    );
}

// T-SKC-11's item-use and HUD-045 picking flow. Buff rendering supplies these hit rectangles.
#[test]
fn t_skc_11_item_own_status_right_click_and_escape() {
    use cs_client::session::skills::StatusEntry;
    let entry = |instance, remaining, extended| StatusEntry {
        instance,
        status: 1,
        skill: Some(20),
        item: None,
        beneficial: true,
        remaining,
        total: remaining,
        cancellable: true,
        form: None,
        extended,
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(505, 1))]))
        .at(
            0,
            ServerMessage::StatusUpdate {
                full: true,
                set: vec![
                    entry(61, None, false),
                    entry(62, Some(10.0), true),
                    entry(63, Some(10.0), false),
                ],
                removed: vec![],
            },
        );
    let settings =
        format!("{SETTINGS}\n[[iwn.inventory.right_click]]\nwhen='use_skill != null'\naction='use'\n");
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    let mut strings = cs_formats::strings::Catalog::new("en").unwrap();
    for (namespace, text) in [
        (
            "skills",
            "\"skills.messages.using\"='Using {name}'\n\"skills.fixture\"='Fixture'",
        ),
        (
            "hud",
            "\"hud.buffs.no_continuance\"='Untimed'\n\"hud.buffs.has_continuance\"='Extended'",
        ),
    ] {
        let table = cs_formats::strings::parse_source("en", namespace, text.as_bytes()).unwrap();
        let bytes = cs_formats::strings::write(&table).unwrap();
        strings
            .insert(&format!("strings/en/{namespace}.csstr"), bytes)
            .unwrap();
    }
    front.content.strings = std::sync::Arc::new(strings);
    open(&mut front, &mut clock);
    let pick = |front: &mut FrontRuntime, clock: &mut FrameLoop, x| {
        let pos = CursorPosition { x, y: 210.0 };
        mouse(front, clock, MouseButton::Right, ButtonState::Pressed, pos);
        mouse(front, clock, MouseButton::Right, ButtonState::Released, pos);
        step_player(front, clock);
    };
    front.set_skill_status_regions(vec![
        (61, [590, 200, 610, 220]),
        (62, [620, 200, 640, 220]),
        (63, [650, 200, 670, 220]),
    ]);
    right(&mut front, &mut clock, "bag0");
    assert_eq!(front.hud().unwrap().lines().back().unwrap().text, "Using Fixture");
    pick(&mut front, &mut clock, 600.0);
    assert_eq!(front.hud().unwrap().lines().back().unwrap().text, "Untimed");
    pick(&mut front, &mut clock, 630.0);
    assert_eq!(front.hud().unwrap().lines().back().unwrap().text, "Extended");
    assert!(item_messages(&log).is_empty());

    pick(&mut front, &mut clock, 660.0);
    assert!(matches!(
        item_messages(&log).as_slice(),
        [ClientMessage::ItemUse {
            at: Pos { area: BAG, index: 0 },
            serial: 505,
            target: None,
            point: None,
            status: Some(63),
            ..
        }]
    ));

    // A new session leaves the item window unlocked for the Escape path.
    let script = WorldScript::new(OWN).at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(505, 1))]));
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    right(&mut front, &mut clock, "bag0");
    key(&mut front, KeyCode::Escape, true);
    step_player(&mut front, &mut clock);
    assert!(!front.pick_skill_status(63));
    assert!(item_messages(&log).is_empty());
}

#[test]
fn t_iwn_090_refused_drop_preserves_the_occupied_slot() {
    let script = WorldScript::new(OWN).at(
        0,
        snapshot(
            0,
            0,
            10,
            vec![(at(BAG, 0), stack(100, 3)), (at(BAG, 1), stack(501, 2))],
        ),
    );
    let settings = format!("{SETTINGS}\n[hotkeys]\nzone_rules=[{{when='number = 501', zones=[65535]}}]");
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    put_on_bar(&mut front, &mut clock, "bag0", "slot_a");
    assert_eq!(count_text(&front, "hotkeys", &["layout_a", "count_a"]), "3");
    put_on_bar(&mut front, &mut clock, "bag1", "slot_a");
    assert_eq!(count_text(&front, "hotkeys", &["layout_a", "count_a"]), "3");
    assert!(item_core(&front).hand.is_none());
    assert!(item_messages(&log).is_empty());
}
