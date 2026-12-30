use super::*;
use cs_client::session::messages::{ServiceAction, ServiceInput, ServiceItem};
use cs_ui::message_box::BoxPlacement;

const SERVICE: &str = "familiar_service";
const NPC: u32 = 73;
const SERVICE_ID: u16 = 4;
const TEXT: &str = "kind='text'\nfont={role='default',size=12}";
const SOUND_ID: u32 = 7;
/// A service with a `confirm` box (IWN-088).
const CONFIRM_ID: u16 = 5;
/// Nation 2's message-box layout (IWN-088, Q-2021).
const NATION_BOX: &str = "ui/message-nation-two.cslayout";
const SOUND: &str = "audio/service-fixture.ogg";
/// The helper popup's layout (NQP-053, Q-2577).
const POPUP: &str = "ui/quest_popup-test.cslayout";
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
    // NQP-053 (Q-2577): the helper's popup, away from the service window, to show when its `item_service` event comes.
    // Without `helper_messages` rows (`helper_rows`) it never shows.
    *registry += &format!("[quest_popup]\nlayout='{POPUP}'\nplace={{anchor={{edge='top-right'}}}}\n");
    source.insert(
        POPUP,
        layout::write(&layout_source(
            "[0,0,200,40]",
            &node("root.children", "txt_talk", "[5,5,195,35]", TEXT),
        ))
        .unwrap(),
    );
    // IWN-088 (Q-2021): nation 2 has a message-box layout of its own, larger, with an entry authored shown; nations 0
    // and 1 keep the shared fixture's.
    let shared = "[message_box]\nlayout = \"ui/message.cslayout\"\n";
    assert!(registry.contains(shared));
    *registry = registry.replace(
        shared,
        &format!(
            "[message_box]\nlayout = {{ \"0\" = \"ui/message.cslayout\", \"1\" = \"ui/message.cslayout\", \
             \"2\" = \"{NATION_BOX}\" }}\n"
        ),
    );
    let mut controls = String::new();
    for (name, rect, kind) in [
        ("message", "[5,5,235,40]", TEXT),
        (
            "entry",
            "[5,45,235,65]",
            "kind='entry'\nfont={role='default',size=12}",
        ),
        ("yes", "[5,80,65,110]", "kind='button'"),
        ("no", "[175,80,235,110]", "kind='button'"),
    ] {
        controls += &node("root.children", name, rect, kind);
    }
    source.insert(
        NATION_BOX,
        layout::write(&layout_source("[0,0,240,120]", &controls)).unwrap(),
    );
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
    {{ id = 4, key = "loud", animation = "success", text = "items.service.success", sound = {SOUND_ID} }},
    {{ id = 5, key = "loud_failure", animation = "failure", text = "items.code.failed", sound = {SOUND_ID} }},
]

[[row]]
id = {CONFIRM_ID}
key = "confirmed"
window = "{SERVICE}"
confirm = "items.service.seal_confirm"
inputs = [{{ role = 0, key = "target", slots = 1, required = 1, accept = "number = 100" }}]
outcomes = [{{ id = 1, key = "done", animation = "none" }}]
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
        // IWN-088 (Q-2167): the overlays sit one pixel outside their cells, so no icon lookup by a cell's
        // rectangle finds them.
        (
            "img_upgrade",
            "[9,17,29,37]",
            "kind='image'\ntexture='icons/test-upgrade.ktx2'",
        ),
        (
            "img_result",
            "[89,17,109,37]",
            "kind='image'\ntexture='icons/test-result.ktx2'",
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

const CONFIRM_TEXT: &str = "Seal the staged item?";

/// Opens the `confirmed` service with `extra` per-service keys and stages its input; nothing is confirmed yet.
fn open_confirmed(extra: &str) -> (FrontRuntime, FrameLoop, Recording) {
    let script = WorldScript::new(OWN)
        .at(0, snapshot(1250, 0, 100, vec![(at(BAG, 0), stack(100, 5))]))
        .at(
            0,
            ServerMessage::ServiceOpen {
                npc: NPC,
                service: CONFIRM_ID,
            },
        );
    let settings = format!("[iwn.services.confirmed]\ncells = [{{role=0,controls=['target']}}]\n{extra}");
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .named_window(SERVICE)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    });
    click_at(&mut front, &mut clock, SERVICE, "a_slot_0", MouseButton::Right);
    assert!(front.ui.messages.focused().is_none());
    (front, clock, log)
}

fn confirm_request() -> ClientMessage {
    ClientMessage::ServiceRequest {
        seq: 0,
        npc: NPC,
        service: CONFIRM_ID,
        action: ServiceAction::Perform,
        inputs: vec![ServiceInput {
            role: 0,
            pos: at(BAG, 0),
            serial: 100,
            count: 1,
        }],
        text: None,
    }
}

/// The confirm box: its rectangle, whether its `entry` shows (none: the layout has no entry) and its placement.
fn confirm_box(front: &FrontRuntime) -> Option<([i32; 4], Option<bool>, BoxPlacement)> {
    let message = front
        .ui
        .messages
        .visible()
        .find(|message| message.request().text == CONFIRM_TEXT)?;
    let tree = &message.tree;
    Some((
        tree.node(tree.root()?)?.rect,
        tree.find(["entry"]).map(|entry| tree.is_visible(entry)),
        message.placement(),
    ))
}

fn click_box(front: &mut FrontRuntime, clock: &mut FrameLoop, button: &str) {
    let message = front
        .ui
        .messages
        .visible()
        .find(|message| message.request().text == CONFIRM_TEXT)
        .unwrap();
    let [l, t, r, b] = message
        .tree
        .node(message.tree.find([button]).unwrap())
        .unwrap()
        .rect;
    let at = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    mouse(front, clock, MouseButton::Left, ButtonState::Pressed, at);
    mouse(front, clock, MouseButton::Left, ButtonState::Released, at);
    run_frames(front, clock, 3);
}

/// A `[width, height]` rectangle centred on `outer`.
fn centred([l, t, r, b]: [i32; 4], [width, height]: [i32; 2]) -> [i32; 4] {
    let x = l + (r - l - width).div_euclid(2);
    let y = t + (b - t - height).div_euclid(2);
    [x, y, x + width, y + height]
}

fn service_rect(front: &FrontRuntime) -> [i32; 4] {
    let id = front.ui.windows.named_window(SERVICE).unwrap();
    front.ui.windows.window(id).unwrap().rect()
}

fn screen(front: &FrontRuntime) -> [i32; 4] {
    let [width, height] = front.ui.windows.viewport();
    [0, 0, width as i32, height as i32]
}

// IWN-088 (Q-2021): without `confirm_at`, `btn_ok` posts the shared UIS-051 box, centred on the screen, and Yes sends
// `perform` as before.
#[test]
fn iwn_088_q2021_confirm_box_defaults_to_the_shared_screen_box() {
    let (mut front, mut clock, log) = open_confirmed("");
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    let (rect, entry, placement) = confirm_box(&front).expect("btn_ok posts the confirm box");
    assert_eq!(placement, BoxPlacement::Screen);
    assert_eq!(rect, centred(screen(&front), [200, 90]));
    assert_ne!(rect, centred(service_rect(&front), [200, 90]));
    assert_eq!(entry, None, "the player's nation 1 layout has no entry");
    assert!(
        item_messages(&log).is_empty(),
        "nothing is sent before the answer"
    );
    click_box(&mut front, &mut clock, "yes");
    assert!(confirm_box(&front).is_none());
    assert_eq!(item_messages(&log), vec![confirm_request()]);
}

// IWN-088 (Q-2021): with `confirm_at = "window"` the box is the window's own: from the player's nation's layout,
// centred on the service window and re-centred when it moves. No closes it sending nothing; Yes sends `perform`.
#[test]
fn iwn_088_q2021_window_box_centres_on_the_service_window_and_moves_with_it() {
    let (mut front, mut clock, log) = open_confirmed("confirm_at = 'window'");
    assert_eq!(front.state().cursor_nation, 1);
    let window = front.ui.windows.named_window(SERVICE).unwrap();
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    let (rect, entry, placement) = confirm_box(&front).expect("btn_ok posts the confirm box");
    assert_eq!(placement, BoxPlacement::Window(window));
    assert_eq!(rect, centred(service_rect(&front), [200, 90]));
    assert_ne!(rect, centred(screen(&front), [200, 90]));
    assert_eq!(entry, None, "the player's nation 1 layout has no entry");

    front.ui.windows.move_to(window, [300, 250]);
    clock.run(&mut front);
    assert_eq!(service_rect(&front)[..2], [300, 250]);
    assert_eq!(confirm_box(&front).unwrap().0, [280, 290, 480, 380]);
    assert_eq!(
        confirm_box(&front).unwrap().0,
        centred(service_rect(&front), [200, 90])
    );

    click_box(&mut front, &mut clock, "no");
    assert!(confirm_box(&front).is_none());
    assert!(item_messages(&log).is_empty(), "No sends nothing");
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    assert_eq!(
        confirm_box(&front).unwrap().0,
        centred(service_rect(&front), [200, 90])
    );
    click_box(&mut front, &mut clock, "yes");
    assert!(confirm_box(&front).is_none());
    assert_eq!(item_messages(&log), vec![confirm_request()]);
}

// IWN-088 (Q-2021): `confirm_layout_nation` draws the window's box from that nation's layout, whatever the player's
// nation, and leaves its entry as that layout authors it (shown here).
#[test]
fn iwn_088_q2021_layout_nation_picks_that_nations_box_with_its_entry_as_authored() {
    let (mut front, mut clock, log) = open_confirmed("confirm_at = 'window'\nconfirm_layout_nation = 2");
    assert_eq!(front.state().cursor_nation, 1);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    let (rect, entry, _) = confirm_box(&front).expect("btn_ok posts the confirm box");
    assert_eq!(rect, centred(service_rect(&front), [240, 120]));
    assert_eq!(
        entry,
        Some(true),
        "the entry shows as nation 2's layout authors it"
    );
    click_box(&mut front, &mut clock, "yes");
    assert!(confirm_box(&front).is_none());
    assert_eq!(item_messages(&log), vec![confirm_request()]);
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
    // IWN-088: a roulette service shows Start and Stop from opening, before anything is staged.
    assert!(visible(&front, SERVICE, "btn_start") && visible(&front, SERVICE, "btn_stop"));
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
    // IWN-088 (Q-2173): a rolling roulette counts as a preview, so the result cover stays hidden.
    assert!(
        !visible(&front, SERVICE, "img_result"),
        "rolling: no result cover"
    );
    assert!(visible(&front, SERVICE, "btn_start") && visible(&front, SERVICE, "btn_stop"));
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
    assert!(
        !visible(&front, SERVICE, "img_result"),
        "stopped, before the reply: no result cover"
    );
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

struct ProbeUi;

impl cs_ui::UiPlatform for ProbeUi {
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_purpose(&mut self, _: cs_ui::ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _: cs_formats::layout::Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _: &str) {}
    fn set_cursor_shape(&mut self, _: cs_ui::CursorShape) {}
}

/// Runs the session's frames and keeps the UI sounds each frame asks for.
struct SoundProbe<'a> {
    front: &'a mut FrontRuntime,
    sounds: Vec<String>,
}

impl cs_engine::frame::FrameHost for SoundProbe<'_> {
    fn step(&mut self, step: cs_engine::frame::FrameStep, time: cs_engine::clock::FrameTime) {
        if step == cs_engine::frame::FrameStep::Ui {
            let frame = self.front.run_ui(&mut ProbeUi);
            self.sounds
                .extend(frame.events.into_iter().filter_map(|event| match event {
                    cs_ui::UiEvent::PlaySound { asset } => Some(asset),
                    _ => None,
                }));
        } else {
            self.front.step(step, time);
        }
    }
}

impl SoundProbe<'_> {
    fn click(&mut self, clock: &mut FrameLoop, id: &str) {
        let position = point(self.front, SERVICE, id);
        for state in [ButtonState::Pressed, ButtonState::Released] {
            self.front.queue_input(InputEvent::MouseButton {
                button: MouseButton::Left,
                state,
                position,
                synthetic: false,
            });
            clock.run(self);
        }
    }

    fn outcome_lines(&self) -> usize {
        self.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text == "Service complete")
            .count()
    }
}

#[test]
fn t_iwn_10_preview_reply_shows_its_result_at_once() {
    // IWN-089 (Q-1870): outcome 4 has a success animation, a text and a sound. A preview reply with it plays no
    // frames, opens the covers at once, shows its result, and prints and plays nothing; a perform reply with the
    // same outcome still does all of that.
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
        )
        .on_send(
            service_request(0, ServiceAction::Preview),
            [(0, service_result(0, ServiceAction::Preview, ItemCode::Ok, 4))],
        )
        .on_send(
            service_request(1, ServiceAction::Perform),
            [(0, service_result(1, ServiceAction::Perform, ItemCode::Ok, 4))],
        );
    // Without a roulette, `btn_ok` performs.
    let settings = SETTINGS.replace("roulette = { '100' = [100, 501, 502] }", "");
    let (mut front, mut clock, log) = start_shaped(script, false, &settings, "0.016666667", |content| {
        content.tables.insert(
            "sound".into(),
            fixture_entity_table(
                "column=[{name='id',type='u32',key=true},{name='asset',type='asset'}]",
                vec![RowInput::new(()).with("id", SOUND_ID).with("asset", SOUND)],
            ),
        );
    });
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .named_window(SERVICE)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    });
    stage(&mut front, &mut clock);
    let result_rect = window_tree(&front, SERVICE)
        .node(control(&front, SERVICE, "result"))
        .unwrap()
        .rect;
    let result_shown = |front: &mut FrontRuntime| {
        roulette_icon(front, result_rect).as_deref() == Some("icons/test-material-b.ktx2")
    };
    let frames_shown = |front: &FrontRuntime| {
        ["img_s_load_0", "img_s_load_1", "img_f_load_0"]
            .iter()
            .any(|frame| visible(front, SERVICE, frame))
    };

    let mut probe = SoundProbe {
        front: &mut front,
        sounds: Vec::new(),
    };
    probe.click(&mut clock, "btn_review");
    assert_eq!(
        item_messages(&log),
        vec![service_request(0, ServiceAction::Preview)]
    );
    let mut waited = 0;
    while !result_shown(probe.front) {
        assert!(
            visible(probe.front, SERVICE, "img_cover_01"),
            "covers close while waiting"
        );
        waited += 1;
        assert!(waited < 30, "the preview result never showed");
        clock.run(&mut probe);
    }
    // The frame the reply lands on already has the covers open and the result in its cell.
    for frame in 0..30 {
        assert!(!visible(probe.front, SERVICE, "img_cover_01"), "frame {frame}");
        assert!(!visible(probe.front, SERVICE, "img_cover_02"), "frame {frame}");
        assert!(!frames_shown(probe.front), "frame {frame}");
        assert!(result_shown(probe.front), "frame {frame}");
        clock.run(&mut probe);
    }
    assert_eq!(probe.outcome_lines(), 0);
    assert!(!probe.sounds.contains(&SOUND.to_owned()), "{:?}", probe.sounds);
    assert_ne!(
        count_text(probe.front, SERVICE, &["text_prompt_sub"]),
        "Service complete"
    );

    probe.click(&mut clock, "btn_ok");
    assert_eq!(
        item_messages(&log),
        vec![
            service_request(0, ServiceAction::Preview),
            service_request(1, ServiceAction::Perform)
        ]
    );
    let mut waited = 0;
    while !frames_shown(probe.front) {
        waited += 1;
        assert!(waited < 30, "the perform frames never played");
        clock.run(&mut probe);
    }
    assert!(visible(probe.front, SERVICE, "img_cover_01"));
    assert_eq!(probe.outcome_lines(), 1);
    assert_eq!(
        probe.sounds.iter().filter(|sound| *sound == SOUND).count(),
        1,
        "{:?}",
        probe.sounds
    );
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
    // Without a roulette, `btn_ok` performs.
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

/// A reply with code `ok` and no `result` item.
fn bare_result(seq: u16, action: ServiceAction, outcome: u8) -> ServerMessage {
    ServerMessage::ServiceResult {
        seq,
        service: SERVICE_ID,
        action,
        code: ItemCode::Ok,
        outcome,
        detail: None,
        result: None,
    }
}

// IWN-088 (Q-2167): `img_result` covers the result cell while neither a success nor a preview shows, and
// `img_upgrade` shows over the target cell only after a success, through every change of the result.
#[test]
fn t_iwn_10_q2167_result_cover_shows_while_neither_a_success_nor_a_preview_shows() {
    use ServiceAction::{Perform, Preview};
    let replies = [
        (Preview, service_result(0, Preview, ItemCode::Ok, 3)),
        (Perform, service_result(1, Perform, ItemCode::Ok, 1)),
        (Preview, service_result(2, Preview, ItemCode::Ok, 3)),
        (Preview, service_result(3, Preview, ItemCode::Ok, 3)),
        (Preview, bare_result(4, Preview, 3)),
        (Perform, service_result(5, Perform, ItemCode::Ok, 2)),
        (Perform, bare_result(6, Perform, 1)),
        (Preview, service_result(7, Preview, ItemCode::Ok, 3)),
        (Perform, service_result(8, Perform, ItemCode::Failed, 0)),
    ];
    let mut script = WorldScript::new(OWN)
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
    let actions = replies.each_ref().map(|(action, _)| *action);
    for (seq, (action, reply)) in (0..).zip(replies) {
        script = script.on_send(service_request(seq, action), [(0, reply)]);
    }
    // `btn_ok` performs while no roulette runs; staging the target posts the confirm box.
    let settings = SETTINGS.replace(
        "roulette = { '100' = [100, 501, 502] }",
        "roulette = { '100' = [100, 501, 502] }\nconfirms = [{when='number = 100', text='items.service.seal_confirm'}]",
    );
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .named_window(SERVICE)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    });
    let result_rect = window_tree(&front, SERVICE)
        .node(control(&front, SERVICE, "result"))
        .unwrap()
        .rect;
    // (`img_upgrade`, `img_result`) visible, and whether a result icon is drawn in the result cell.
    let state = |front: &mut FrontRuntime| {
        (
            visible(front, SERVICE, "img_upgrade"),
            visible(front, SERVICE, "img_result"),
            roulette_icon(front, result_rect).as_deref() == Some("icons/test-material-b.ktx2"),
        )
    };
    let covered = (false, true, false);
    let previewed = (false, false, true);
    let succeeded = (true, false, true);
    let request = |front: &mut FrontRuntime, clock: &mut FrameLoop, button: &str| {
        click_at(front, clock, SERVICE, button, MouseButton::Left);
        run_frames(front, clock, 30);
    };
    let perform = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        click_at(front, clock, SERVICE, "btn_ok", MouseButton::Left);
        click_box(front, clock, "yes");
        run_frames(front, clock, 30);
    };

    assert_eq!(state(&mut front), covered, "on opening");
    stage(&mut front, &mut clock);
    assert_eq!(state(&mut front), covered, "staged");
    request(&mut front, &mut clock, "btn_review");
    assert_eq!(state(&mut front), previewed, "after a preview reply");

    // OK posts the box; the preview stays shown, uncovered, while the box is up.
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    run_frames(&mut front, &mut clock, 3);
    assert!(confirm_box(&front).is_some());
    assert_eq!(item_messages(&log).len(), 1, "nothing is sent before the answer");
    assert_eq!(state(&mut front), previewed, "under the confirm box");
    click_box(&mut front, &mut clock, "yes");
    run_frames(&mut front, &mut clock, 30);
    assert_eq!(state(&mut front), succeeded, "after a success");
    // The next press returns the result to the copy.
    click_at(&mut front, &mut clock, SERVICE, "text_gold", MouseButton::Left);
    assert_eq!(state(&mut front), covered, "after the result is returned");

    stage(&mut front, &mut clock);
    request(&mut front, &mut clock, "btn_review");
    assert_eq!(state(&mut front), previewed, "after a second preview");
    click_at(&mut front, &mut clock, SERVICE, "btn_cancel", MouseButton::Left);
    assert_eq!(state(&mut front), covered, "after Cancel");

    stage(&mut front, &mut clock);
    request(&mut front, &mut clock, "btn_review");
    assert_eq!(state(&mut front), previewed, "after a third preview");
    request(&mut front, &mut clock, "btn_review");
    assert_eq!(
        state(&mut front),
        covered,
        "after a preview reply without a result"
    );

    perform(&mut front, &mut clock);
    assert_eq!(
        state(&mut front),
        (false, true, true),
        "a result that is not a success stays covered"
    );
    click_at(&mut front, &mut clock, SERVICE, "text_gold", MouseButton::Left);
    assert_eq!(state(&mut front), covered, "after that result is returned");

    stage(&mut front, &mut clock);
    perform(&mut front, &mut clock);
    assert_eq!(
        state(&mut front),
        covered,
        "a success reply without a result shows no overlay of its own"
    );

    stage(&mut front, &mut clock);
    request(&mut front, &mut clock, "btn_review");
    assert_eq!(state(&mut front), previewed, "after a fourth preview");
    perform(&mut front, &mut clock);
    assert_eq!(
        state(&mut front),
        covered,
        "after a failure code resets the window"
    );

    // Q-2173: a rolling roulette counts as a preview; Cancel, or declining Stop's box, ends the roll unsettled.
    // Rolling for a while keeps the next staging's right click from reading as a double click.
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_start", MouseButton::Left);
    run_frames(&mut front, &mut clock, 15);
    assert!(!visible(&front, SERVICE, "img_result"), "rolling");
    click_at(&mut front, &mut clock, SERVICE, "btn_cancel", MouseButton::Left);
    assert_eq!(state(&mut front), covered, "after Cancel ends the roll");
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_start", MouseButton::Left);
    run_frames(&mut front, &mut clock, 15);
    click_at(&mut front, &mut clock, SERVICE, "btn_stop", MouseButton::Left);
    run_frames(&mut front, &mut clock, 3);
    assert!(confirm_box(&front).is_some());
    assert!(!visible(&front, SERVICE, "img_result"), "stopped, under the box");
    click_box(&mut front, &mut clock, "no");
    assert_eq!(state(&mut front), covered, "after Stop's box is declined");
    assert_eq!(count_text(&front, SERVICE, &["text_prompt"]), "Materials ready");
    assert_eq!(
        item_messages(&log),
        (0..)
            .zip(actions)
            .map(|(seq, action)| service_request(seq, action))
            .collect::<Vec<_>>()
    );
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

// SKC-032, IWN-005 (Q-2053): a disabled `use_skill` item slot is covered as any skill slot is, by
// `skills.window.disabled_colour`, not by `iwn.tint_disabled`, which is only for `item`-mode slots.
#[test]
fn q_2053_a_disabled_use_skill_slot_takes_the_skill_cover_colour() {
    use cs_client::session::messages::state_bits::STUNNED;
    // The skill cover keeps its default; the item tint is moved so the two can be told apart.
    const ITEM_TINT: u32 = 0xa010_2030;
    const COVER: u32 = 0xa028_2828;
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
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(
                0,
                ServerMessage::EntityState {
                    id: OWN,
                    state: STUNNED,
                    hp_pct: 100,
                },
            )],
        );
    let settings = format!(
        "{SETTINGS}\n[[iwn.inventory.right_click]]\nwhen='area = 1 & use_skill != null'\naction='hotkey'\n[hotkeys]\nitem_mode='use_skill'\n[iwn]\ntint_disabled={ITEM_TINT}\n"
    );
    let (mut front, mut clock, _log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    right(&mut front, &mut clock, "bag0");
    let covers = |front: &mut FrontRuntime, colour: u32| {
        draw(front)
            .quads
            .iter()
            .filter(|quad| quad.colour == colour)
            .count()
    };
    assert_eq!(covers(&mut front, COVER), 0, "skill 17 passes its light check");
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    run_frames(&mut front, &mut clock, 3);
    assert_eq!(
        covers(&mut front, COVER),
        1,
        "the stunned slot takes the skill cover"
    );
    assert_eq!(covers(&mut front, ITEM_TINT), 0, "not iwn.tint_disabled");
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

// Q-1842 (UIS-052, HUD-045): a focused OK box leaves status picking the mouse outside it: the item's right click
// starts picking, and a right click on a status icon picks it while the box stays open.
#[test]
fn uis_052_focused_box_leaves_status_picking_its_right_click() {
    use cs_client::session::skills::StatusEntry;
    let script = WorldScript::new(OWN)
        .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(505, 1))]))
        .at(
            0,
            ServerMessage::StatusUpdate {
                full: true,
                set: vec![StatusEntry {
                    instance: 63,
                    status: 1,
                    skill: Some(20),
                    item: None,
                    beneficial: true,
                    remaining: Some(10.0),
                    total: Some(10.0),
                    cancellable: true,
                    form: None,
                    extended: false,
                }],
                removed: vec![],
            },
        );
    let settings =
        format!("{SETTINGS}\n[[iwn.inventory.right_click]]\nwhen='use_skill != null'\naction='use'\n");
    let (mut front, mut clock, log) = start_with(script, false, &settings, "0.05");
    open(&mut front, &mut clock);
    let rect = super::post_ok_box(&mut front);
    // The icon lies just right of the box, and the inventory's cell just left of it.
    let [l, t, r, _] = rect;
    front.set_skill_status_regions(vec![(63, [r + 10, t, r + 30, t + 20])]);
    let icon = CursorPosition {
        x: f64::from(r + 20),
        y: f64::from(t + 10),
    };
    let cell = point(&front, "inventory", "bag0");
    let id = front.ui.windows.named_window("inventory").unwrap();
    front.ui.windows.offset_window(
        id,
        [
            (f64::from(l - 30) - cell.x) as i32,
            (f64::from(t + 2) - cell.y) as i32,
        ],
    );
    clock.run(&mut front);
    assert!(
        !super::inside(rect, icon) && !super::inside(rect, point(&front, "inventory", "bag0")),
        "the item and the icon lie outside the box"
    );
    right(&mut front, &mut clock, "bag0");
    assert!(
        front.input.world.skill_targeting,
        "the right click reached the inventory"
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Right,
        ButtonState::Pressed,
        icon,
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Right,
        ButtonState::Released,
        icon,
    );
    step_player(&mut front, &mut clock);
    assert!(
        matches!(
            item_messages(&log).as_slice(),
            [ClientMessage::ItemUse { status: Some(63), .. }]
        ),
        "the right click reached the status icon"
    );
    assert!(front.ui.messages.focused().is_some(), "the box stays open");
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

// MAP-210 (Q-2281), UIS-023, IWN-061: a choice of a `hides_others`, `hide_on_move` menu (as an anvil's upgrade
// choice) answered by `ServiceOpen` still opens the service window, which hides the menu: the choice ended the menu,
// so neither the menu nor the service sends `NpcWindowClose`, and the service window stays open.
#[test]
fn map_210_q2281_a_service_window_opens_from_a_hiding_menu() {
    let select = ClientMessage::NpcMenuChoice {
        npc: NPC,
        menu: 4,
        choice: 2,
    };
    let script = WorldScript::new(OWN)
        .at(0, snapshot(1250, 0, 100, vec![(at(BAG, 0), stack(100, 5))]))
        .on_send(
            ClientMessage::Emote { action: 0 },
            [(
                0,
                ServerMessage::NpcMenu {
                    npc: NPC,
                    menu: 4,
                    mall_shown: None,
                },
            )],
        )
        .on_send(
            select.clone(),
            [(
                0,
                ServerMessage::ServiceOpen {
                    npc: NPC,
                    service: SERVICE_ID,
                },
            )],
        );
    let (mut front, mut clock, log) = start_with(script, false, SETTINGS, "0.05");
    super::npc_windows::style_window(&mut front, "npc_menu", &super::npc_windows::MENU_STYLES);
    let showing = |front: &FrontRuntime, name: &str| {
        front
            .ui
            .windows
            .named_window(name)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    };
    front.send_world(ClientMessage::Emote { action: 0 }).unwrap();
    run_until(&mut front, &mut clock, |front| showing(front, "npc_menu"));
    click_at(&mut front, &mut clock, "npc_menu", "choose", MouseButton::Left);
    run_until(&mut front, &mut clock, |front| showing(front, SERVICE));
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert_eq!(logged(&log, &select), 1);
    assert!(showing(&front, SERVICE), "the service window stays open");
    assert!(!showing(&front, "npc_menu"));
    let closes = log
        .messages()
        .iter()
        .filter(|entry| matches!(entry.message, ClientMessage::NpcWindowClose { .. }))
        .count();
    assert_eq!(closes, 0);
}

/// IWN-089A (Q-2414): the fixture service's run: three frames the layout has, then a fourth it lacks.
const RUN: &str = "run = { frames = ['group_img_load_0', 'group_img_load_1', 'group_img_load_2', 'group_img_load_3'], \
                   group = 'group_fx', cover = 'img_cover' }";
const RUN_COVER: &str = "icons/test-run-cover.ktx2";
/// The frames the layout has and the pictures each holds.
const RUN_FRAMES: [u8; 3] = [2, 2, 1];

fn run_picture(frame: usize, picture: u8) -> String {
    format!("icons/test-run-{frame}-{picture}.ktx2")
}

fn run_pictures(frame: usize) -> impl Iterator<Item = String> {
    (0..RUN_FRAMES.get(frame).copied().unwrap_or(0)).map(move |picture| run_picture(frame, picture))
}

/// IWN-089A: adds `group_fx` to the service layout, holding `img_cover` and the frames `group_img_load_0` and up, one
/// for each entry of `pictures`, each a group of that many pictures (`RUN_FRAMES` for the fixture's run). The layout
/// authors all of them shown.
fn run_layout_with(content: &mut FrontContent, pictures: &[u8]) {
    let rect = "[90,0,108,50]";
    let image = |texture: &str| format!("kind='image'\ntexture='{texture}'\nuv=[0,0,1,1]");
    let mut controls = node("root.children", "group_fx", rect, "kind='window'");
    controls += &node("root.children.children", "img_cover", rect, &image(RUN_COVER));
    for (frame, &pictures) in pictures.iter().enumerate() {
        controls += &node(
            "root.children.children",
            &format!("group_img_load_{frame}"),
            rect,
            "kind='window'",
        );
        for picture in 0..pictures {
            controls += &node(
                "root.children.children.children",
                &format!("img_{picture}"),
                rect,
                &image(&run_picture(frame, picture)),
            );
        }
    }
    let children = layout_source("[0,0,160,170]", &controls).root.children;
    content
        .layouts
        .get_mut(&format!("ui/{SERVICE}-test.cslayout"))
        .unwrap()
        .root
        .children
        .extend(children);
}

fn start_run(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    start_run_with(script, RUN, |_| {})
}

/// Starts the run fixture with `run` as the service's run, and `shape` applied to the content after the run's layout.
fn start_run_with(
    script: WorldScript,
    run: &str,
    shape: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    start_run_in(script, run, &RUN_FRAMES, shape)
}

/// `start_run_with` on a layout whose run has as many frames as `pictures` has entries (`run_layout_with`).
fn start_run_in(
    script: WorldScript,
    run: &str,
    pictures: &[u8],
    shape: impl FnOnce(&mut FrontContent),
) -> (FrontRuntime, FrameLoop, Recording) {
    // Without a roulette, `btn_ok` performs.
    let settings = SETTINGS.replace("roulette = { '100' = [100, 501, 502] }", run);
    let (mut front, mut clock, log) = start_shaped(script, false, &settings, "0.016666667", |content| {
        run_layout_with(content, pictures);
        shape(content);
    });
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .named_window(SERVICE)
            .and_then(|id| front.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    });
    (front, clock, log)
}

fn run_visible(front: &FrontRuntime, path: &str) -> bool {
    let tree = window_tree(front, SERVICE);
    let node = tree.find(path.split('/'));
    assert!(node.is_some(), "the layout lacks {path}");
    tree.is_visible(node.unwrap())
}

fn run_frame(front: &FrontRuntime, frame: usize) -> bool {
    run_visible(front, &format!("group_fx/group_img_load_{frame}"))
}

fn run_frames_shown(front: &FrontRuntime) -> Vec<usize> {
    (0..RUN_FRAMES.len())
        .filter(|&frame| run_frame(front, frame))
        .collect()
}

/// Whether the button takes presses. A request or a run holding the window only blocks them: the button is not
/// disabled then and keeps its look (UIS-030, Q-2474).
fn enabled(front: &FrontRuntime, id: &str) -> bool {
    let node = window_tree(front, SERVICE)
        .node(control(front, SERVICE, id))
        .unwrap();
    assert!(!node.disabled || id != "btn_cancel", "{id} is never disabled");
    !node.disabled && !node.ignores_input
}

fn assets_drawn(front: &mut FrontRuntime) -> Vec<String> {
    draw(front)
        .quads
        .iter()
        .filter_map(|quad| quad.texture.asset_id().map(str::to_owned))
        .collect()
}

fn legacy_shown(front: &FrontRuntime) -> bool {
    [
        "img_cover_01",
        "img_cover_02",
        "img_s_load_0",
        "img_s_load_1",
        "img_f_load_0",
    ]
    .iter()
    .any(|id| visible(front, SERVICE, id))
}

/// Runs frames until the pending reply is handled (`btn_cancel` is enabled again once no request or run holds the
/// window), checking that the group and cover show while it waits and no frame does.
fn wait_for_reply(front: &mut FrontRuntime, clock: &mut FrameLoop, what: &str) {
    let mut waited = 0;
    while !enabled(front, "btn_cancel") && run_frames_shown(front).is_empty() {
        assert!(
            run_visible(front, "group_fx"),
            "{what}: the group shows while waiting"
        );
        assert!(
            run_visible(front, "group_fx/img_cover"),
            "{what}: the cover shows while waiting"
        );
        assert!(!legacy_shown(front), "{what}");
        waited += 1;
        assert!(waited < 30, "{what}: no reply");
        clock.run(front);
    }
}

// IWN-089A (Q-2414): with a `run`, a perform reply whose outcome has an animation plays the run's frames, a success and
// a failure alike: one frame shown at a time, in order, each for one `iwn.service_frame` (0.1 s, six frames at 60 Hz),
// the missing fourth skipped; the group and cover show from sending until the run ends, when all hide and the result
// shows. The lock lasts as long as the run, with no cover steps after it. IWN-089's covers and frame rows stay hidden.
#[test]
fn iwn_089a_q2414_run_plays_its_frames_in_order_for_both_outcomes() {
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
        )
        .on_send(
            service_request(0, ServiceAction::Perform),
            [(0, service_result(0, ServiceAction::Perform, ItemCode::Ok, 1))],
        )
        .on_send(
            service_request(1, ServiceAction::Perform),
            [(0, service_result(1, ServiceAction::Perform, ItemCode::Ok, 2))],
        );
    let (mut front, mut clock, log) = start_run(script);
    // Outside a run the group and every frame are hidden, though the layout authors them shown.
    assert!(!run_visible(&front, "group_fx"));
    assert!(!run_visible(&front, "group_fx/img_cover"));
    assert!(run_frames_shown(&front).is_empty());
    assert!(!assets_drawn(&mut front).contains(&RUN_COVER.to_owned()));
    let result_rect = window_tree(&front, SERVICE)
        .node(control(&front, SERVICE, "result"))
        .unwrap()
        .rect;
    for (seq, outcome) in [(0_u16, "success"), (1, "failure")] {
        click_at(&mut front, &mut clock, SERVICE, "text_gold", MouseButton::Left);
        stage(&mut front, &mut clock);
        click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
        assert_eq!(
            item_messages(&log).last(),
            Some(&service_request(seq, ServiceAction::Perform)),
            "{outcome}"
        );
        wait_for_reply(&mut front, &mut clock, outcome);
        for step in 0..RUN_FRAMES.len() * 6 {
            let frame = step / 6;
            assert_eq!(run_frames_shown(&front), [frame], "{outcome} step {step}");
            assert!(run_visible(&front, "group_fx"), "{outcome} step {step}");
            assert!(run_visible(&front, "group_fx/img_cover"), "{outcome} step {step}");
            assert!(!legacy_shown(&front), "{outcome} step {step}");
            assert!(!enabled(&front, "btn_cancel"), "{outcome} step {step}: locked");
            let drawn = assets_drawn(&mut front);
            assert!(drawn.contains(&RUN_COVER.to_owned()), "{outcome} step {step}");
            for other in 0..RUN_FRAMES.len() {
                for picture in run_pictures(other) {
                    assert_eq!(
                        drawn.contains(&picture),
                        other == frame,
                        "{outcome} step {step}: {picture}"
                    );
                }
            }
            clock.run(&mut front);
        }
        // The run, and the lock with it, ends with its last frame: everything hides and the result shows.
        assert!(enabled(&front, "btn_cancel"), "{outcome}: unlocked");
        for _ in 0..12 {
            assert!(run_frames_shown(&front).is_empty(), "{outcome}");
            assert!(!run_visible(&front, "group_fx"), "{outcome}");
            assert!(!run_visible(&front, "group_fx/img_cover"), "{outcome}");
            assert!(!legacy_shown(&front), "{outcome}");
            assert_eq!(
                roulette_icon(&mut front, result_rect).as_deref(),
                Some("icons/test-material-b.ktx2"),
                "{outcome}"
            );
            clock.run(&mut front);
        }
    }
}

// IWN-089A (Q-2414): any reply other than a perform whose outcome has an animation hides the group and cover at once
// and plays no frame: a preview (whose outcome has one), a refusal, and an outcome without one.
#[test]
fn iwn_089a_q2414_a_preview_a_refusal_and_a_plain_outcome_play_no_run() {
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
        )
        .on_send(
            service_request(0, ServiceAction::Preview),
            [(0, service_result(0, ServiceAction::Preview, ItemCode::Ok, 1))],
        )
        .on_send(
            service_request(1, ServiceAction::Perform),
            [(0, service_result(1, ServiceAction::Perform, ItemCode::Failed, 0))],
        )
        .on_send(
            service_request(2, ServiceAction::Perform),
            [(0, service_result(2, ServiceAction::Perform, ItemCode::Ok, 3))],
        );
    let (mut front, mut clock, log) = start_run(script);
    for (seq, action, button, reply) in [
        (0_u16, ServiceAction::Preview, "btn_review", "preview"),
        (1, ServiceAction::Perform, "btn_ok", "refusal"),
        (2, ServiceAction::Perform, "btn_ok", "no animation"),
    ] {
        // A preview keeps the staging; Cancel resets it.
        click_at(&mut front, &mut clock, SERVICE, "btn_cancel", MouseButton::Left);
        stage(&mut front, &mut clock);
        click_at(&mut front, &mut clock, SERVICE, button, MouseButton::Left);
        assert_eq!(
            item_messages(&log).last(),
            Some(&service_request(seq, action)),
            "{reply}"
        );
        wait_for_reply(&mut front, &mut clock, reply);
        for step in 0..24 {
            assert!(enabled(&front, "btn_cancel"), "{reply} step {step}");
            assert!(run_frames_shown(&front).is_empty(), "{reply} step {step}");
            assert!(!run_visible(&front, "group_fx"), "{reply} step {step}");
            assert!(!run_visible(&front, "group_fx/img_cover"), "{reply} step {step}");
            assert!(!legacy_shown(&front), "{reply} step {step}");
            let drawn = assets_drawn(&mut front);
            assert!(
                (0..RUN_FRAMES.len())
                    .flat_map(run_pictures)
                    .chain([RUN_COVER.to_owned()])
                    .all(|asset| !drawn.contains(&asset)),
                "{reply} step {step}: {drawn:?}"
            );
            clock.run(&mut front);
        }
    }
}

/// The icon of the fixture's result item (`stack(502, 1)`).
const RESULT_ICON: &str = "icons/test-material-b.ktx2";

/// IWN-089A (#225): what the result cell shows: the icon drawn in it, and whether `img_upgrade` and `img_result` show.
fn result_view(front: &mut FrontRuntime) -> (Option<String>, bool, bool) {
    let rect = window_tree(front, SERVICE)
        .node(control(front, SERVICE, "result"))
        .unwrap()
        .rect;
    let upgrade = visible(front, SERVICE, "img_upgrade");
    let covered = visible(front, SERVICE, "img_result");
    (roulette_icon(front, rect), upgrade, covered)
}

/// IWN-089A (#225): opens the run fixture, stages, performs, and runs frames until the reply with `outcome` lands and
/// its run shows its first frame.
fn perform_run(outcome: u8, what: &str) -> (FrontRuntime, FrameLoop) {
    perform_run_with(RUN, outcome, what)
}

/// `perform_run` with `run` as the service's run.
fn perform_run_with(run: &str, outcome: u8, what: &str) -> (FrontRuntime, FrameLoop) {
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, outcome);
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
        )
        .on_send(service_request(0, ServiceAction::Perform), [(0, reply)]);
    let (mut front, mut clock, log) = start_run_with(script, run, |_| {});
    assert_eq!(result_view(&mut front), (None, false, true), "{what}: opening");
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    assert_eq!(
        item_messages(&log),
        vec![service_request(0, ServiceAction::Perform)],
        "{what}"
    );
    wait_for_reply(&mut front, &mut clock, what);
    assert_eq!(run_frames_shown(&front), [0], "{what}: the run starts");
    (front, clock)
}

// IWN-089A (Q-2414, #225): a run plays its frames, "then all are hidden and the result shows". Through a success's
// frames the result cell stays empty, `img_upgrade` hidden and `img_result` over the cell, as with no result; once the
// last frame is done the success shows its item, with `img_upgrade` and without `img_result` (Q-2167).
#[test]
fn iwn_089a_q2414_a_success_shows_its_result_after_the_last_frame() {
    let (mut front, mut clock) = perform_run(1, "success");
    for step in 0..RUN_FRAMES.len() * 6 {
        assert_eq!(run_frames_shown(&front), [step / 6], "step {step}");
        assert_eq!(result_view(&mut front), (None, false, true), "step {step}");
        clock.run(&mut front);
    }
    assert!(run_frames_shown(&front).is_empty(), "the run is over");
    for step in 0..12 {
        assert_eq!(
            result_view(&mut front),
            (Some(RESULT_ICON.to_owned()), true, false),
            "after the run, step {step}"
        );
        clock.run(&mut front);
    }
}

// IWN-089A (Q-2414, #225): a failure's frames hold the result as a success's do: the result cell stays empty under
// `img_result` until the last frame; then the result shows, still under `img_result`, as a perform result that is not
// a success (Q-2167).
#[test]
fn iwn_089a_q2414_a_failure_leaves_the_result_cell_empty_through_its_frames() {
    let (mut front, mut clock) = perform_run(2, "failure");
    for step in 0..RUN_FRAMES.len() * 6 {
        assert_eq!(run_frames_shown(&front), [step / 6], "step {step}");
        assert_eq!(result_view(&mut front), (None, false, true), "step {step}");
        clock.run(&mut front);
    }
    assert!(run_frames_shown(&front).is_empty(), "the run is over");
    for step in 0..12 {
        assert_eq!(
            result_view(&mut front),
            (Some(RESULT_ICON.to_owned()), false, true),
            "after the run, step {step}"
        );
        clock.run(&mut front);
    }
}

// IWN-089A (Q-2414, #225): only a run's frames hold the result. A preview reply (whose outcome has an animation) and a
// perform whose outcome has none play no frames, so their result shows on the frame the reply lands: a preview without
// `img_result` (IWN-089, Q-1870), the plain perform result under it.
#[test]
fn iwn_089a_q2414_a_preview_or_a_plain_outcome_shows_its_result_at_once() {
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
        )
        .on_send(
            service_request(0, ServiceAction::Preview),
            [(0, service_result(0, ServiceAction::Preview, ItemCode::Ok, 1))],
        )
        .on_send(
            service_request(1, ServiceAction::Perform),
            [(0, service_result(1, ServiceAction::Perform, ItemCode::Ok, 3))],
        );
    let (mut front, mut clock, log) = start_run(script);
    stage(&mut front, &mut clock);
    // A preview keeps the staging, so OK then performs with it.
    for (seq, action, button, reply, shown) in [
        (0_u16, ServiceAction::Preview, "btn_review", "preview", false),
        (1, ServiceAction::Perform, "btn_ok", "no animation", true),
    ] {
        click_at(&mut front, &mut clock, SERVICE, button, MouseButton::Left);
        assert_eq!(
            item_messages(&log).last(),
            Some(&service_request(seq, action)),
            "{reply}"
        );
        wait_for_reply(&mut front, &mut clock, reply);
        for step in 0..12 {
            assert!(run_frames_shown(&front).is_empty(), "{reply} step {step}");
            assert_eq!(
                result_view(&mut front),
                (Some(RESULT_ICON.to_owned()), false, shown),
                "{reply} step {step}"
            );
            clock.run(&mut front);
        }
    }
}

/// IWN-089A (Q-2544): the sound table the fixture's loud outcomes (4 and 5) play from.
fn sound_table(content: &mut FrontContent) {
    content.tables.insert(
        "sound".into(),
        fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='asset',type='asset'}]",
            vec![RowInput::new(()).with("id", SOUND_ID).with("asset", SOUND)],
        ),
    );
}

/// The script of the run fixture: the bag, the opening, and `replies` to the first perform.
fn run_script(replies: Vec<(u32, ServerMessage)>) -> WorldScript {
    WorldScript::new(OWN)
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
        )
        .on_send(service_request(0, ServiceAction::Perform), replies)
}

/// Runs frames through the probe until the pending reply is handled, as `wait_for_reply` does.
fn probe_reply(probe: &mut SoundProbe<'_>, clock: &mut FrameLoop, what: &str) {
    let mut waited = 0;
    while !enabled(probe.front, "btn_cancel") && run_frames_shown(probe.front).is_empty() {
        waited += 1;
        assert!(waited < 30, "{what}: no reply");
        clock.run(&mut *probe);
    }
}

/// The information lines with `text`.
fn lines(front: &FrontRuntime, text: &str) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text == text)
        .count()
}

/// How often the fixture's outcome sound has played.
fn played(probe: &SoundProbe<'_>) -> usize {
    probe.sounds.iter().filter(|sound| *sound == SOUND).count()
}

/// The icon drawn in the service window's cell `id`.
fn icon_in(front: &mut FrontRuntime, id: &str) -> Option<String> {
    let rect = window_tree(front, SERVICE)
        .node(control(front, SERVICE, id))
        .unwrap()
        .rect;
    roulette_icon(front, rect)
}

/// The alpha the run's cover draws with, when it draws.
fn cover_alpha(front: &mut FrontRuntime) -> Option<u32> {
    draw(front)
        .quads
        .iter()
        .find(|quad| quad.texture.asset_id() == Some(RUN_COVER))
        .map(|quad| quad.colour >> 24)
}

fn service_open(front: &FrontRuntime) -> bool {
    front
        .ui
        .windows
        .named_window(SERVICE)
        .and_then(|id| front.ui.windows.window(id))
        .is_some_and(|window| window.accepts_input())
}

// IWN-089A (Q-2544): with a run the whole outcome waits for its last frame. Through the frames the outcome's text has
// not printed, its sound has not played and the prompt is the one from before; on the frame after the last all three
// come together, for a success (outcome 4) and a failure (outcome 5) alike.
#[test]
fn iwn_089a_q2544_the_text_sound_and_prompt_wait_for_the_last_frame() {
    for (outcome, text, what) in [(4, "Service complete", "success"), (5, "Move refused", "failure")] {
        let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, outcome);
        let (mut front, mut clock, log) = start_run_with(run_script(vec![(0, reply)]), RUN, sound_table);
        stage(&mut front, &mut clock);
        let mut probe = SoundProbe {
            front: &mut front,
            sounds: Vec::new(),
        };
        probe.click(&mut clock, "btn_ok");
        assert_eq!(
            item_messages(&log),
            vec![service_request(0, ServiceAction::Perform)],
            "{what}"
        );
        probe_reply(&mut probe, &mut clock, what);
        for step in 0..RUN_FRAMES.len() * 6 {
            assert_eq!(run_frames_shown(probe.front), [step / 6], "{what} step {step}");
            assert_eq!(lines(probe.front, text), 0, "{what} step {step}: no text yet");
            assert_eq!(played(&probe), 0, "{what} step {step}: no sound yet");
            assert_eq!(
                count_text(probe.front, SERVICE, &["text_prompt"]),
                "Choose materials",
                "{what} step {step}: the prompt from before"
            );
            clock.run(&mut probe);
        }
        assert!(
            run_frames_shown(probe.front).is_empty(),
            "{what}: the run is over"
        );
        for step in 0..12 {
            assert_eq!(lines(probe.front, text), 1, "{what} after the run, step {step}");
            assert_eq!(played(&probe), 1, "{what} after the run, step {step}");
            assert_eq!(
                count_text(probe.front, SERVICE, &["text_prompt"]),
                text,
                "{what} after the run, step {step}"
            );
            clock.run(&mut probe);
        }
    }
}

// IWN-089A (Q-2544): the inputs stay in their cells under the cover through the run, and the copy shows the bag as it
// was when OK was pressed, though the reply's inventory update has already put the result in the target's place; on
// the frame after the last the inputs go as the result shows, and the copy follows the update (the result's place
// stays empty while the result is in its cell).
#[test]
fn iwn_089a_q2544_the_inputs_stay_in_their_cells_until_the_result_shows() {
    let update = ServerMessage::InventoryUpdate {
        changes: vec![
            SlotChange {
                pos: at(BAG, 0),
                inst: Some(stack(502, 1)),
            },
            SlotChange {
                pos: at(BAG, 1),
                inst: Some(stack(501, 4)),
            },
        ],
        money: None,
        weight: None,
        areas: None,
        notice: None,
        reason: InventoryReason::Service,
    };
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 1);
    let (mut front, mut clock, log) = start_run(run_script(vec![(0, update), (0, reply)]));
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    assert_eq!(
        item_messages(&log),
        vec![service_request(0, ServiceAction::Perform)]
    );
    wait_for_reply(&mut front, &mut clock, "update");
    let material = || Some("icons/test-material-a.ktx2".to_owned());
    for step in 0..RUN_FRAMES.len() * 6 {
        assert_eq!(run_frames_shown(&front), [step / 6], "step {step}");
        assert_eq!(
            icon_in(&mut front, "target"),
            Some(ICON.to_owned()),
            "step {step}"
        );
        assert_eq!(icon_in(&mut front, "first"), material(), "step {step}");
        assert_eq!(icon_in(&mut front, "result"), None, "step {step}");
        assert_eq!(
            icon_in(&mut front, "a_slot_0"),
            Some(ICON.to_owned()),
            "step {step}"
        );
        assert_eq!(count_text(&front, SERVICE, &["s_count_10"]), "4", "step {step}");
        clock.run(&mut front);
    }
    assert!(run_frames_shown(&front).is_empty(), "the run is over");
    for step in 0..12 {
        assert_eq!(icon_in(&mut front, "target"), None, "after the run, step {step}");
        assert_eq!(icon_in(&mut front, "first"), None, "after the run, step {step}");
        assert_eq!(
            icon_in(&mut front, "result"),
            Some(RESULT_ICON.to_owned()),
            "after the run, step {step}"
        );
        assert_eq!(
            icon_in(&mut front, "a_slot_0"),
            None,
            "after the run, step {step}"
        );
        assert_eq!(
            icon_in(&mut front, "a_slot_1"),
            material(),
            "after the run, step {step}"
        );
        clock.run(&mut front);
    }
}

// IWN-089A (Q-2544): closing the window during a run ends it: the server's close lands a few frames into the run, and
// the outcome's text and sound, held until then, come at once, and only once.
#[test]
fn iwn_089a_q2544_closing_during_a_run_gives_the_text_and_the_sound_at_once() {
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 4);
    let close = ServerMessage::NpcWindowClose {
        npc: NPC,
        window: NpcWindow::Service,
        code: None,
        detail: None,
    };
    let (mut front, mut clock, _log) =
        start_run_with(run_script(vec![(0, reply), (3, close)]), RUN, sound_table);
    stage(&mut front, &mut clock);
    let mut probe = SoundProbe {
        front: &mut front,
        sounds: Vec::new(),
    };
    probe.click(&mut clock, "btn_ok");
    probe_reply(&mut probe, &mut clock, "close");
    let mut steps = 0;
    while service_open(probe.front) {
        assert!(
            !run_frames_shown(probe.front).is_empty(),
            "step {steps}: the run plays"
        );
        assert_eq!(probe.outcome_lines(), 0, "step {steps}");
        assert_eq!(played(&probe), 0, "step {steps}");
        steps += 1;
        assert!(steps < RUN_FRAMES.len() * 6, "the window closes during the run");
        clock.run(&mut probe);
    }
    assert!(steps > 0, "the run had begun");
    for step in 0..30 {
        assert_eq!(probe.outcome_lines(), 1, "after the close, step {step}");
        assert_eq!(played(&probe), 1, "after the close, step {step}");
        clock.run(&mut probe);
    }
}

/// NQP-053 (Q-2577): what the helper says for the fixture service's `item_service` event, by key: 1 a success, 2 a
/// failure.
const HELPER_SUCCESS: &str = "Browse wares";
const HELPER_FAILURE: &str = "Choose a service";

/// NQP-053 (Q-2577): the helper's `item_service` rows, one for each key, shown long enough to be seen.
fn helper_rows(content: &mut FrontContent) {
    use cs_formats::table::{KeyRef, Lookup, Table, source};
    let engine = engine_tables().unwrap();
    let schema = engine.get("helper_messages").unwrap();
    let rows = "
[[row]]
id=1
event='item_service'
key=1
speaker='popup'
text='items.test.choice'
time=30.0
priority=1
[[row]]
id=2
event='item_service'
key=2
speaker='popup'
text='items.test.menu'
time=30.0
priority=1
";
    let compiled = source::compile_with_schema(
        schema,
        "tables/helper_messages.toml",
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    content.tables.insert(
        "helper_messages".into(),
        Table::from_bytes_expecting(&compiled.bytes, schema).unwrap(),
    );
}

/// NQP-053 (Q-2577): what the helper's popup says while it shows.
fn helper_says(front: &FrontRuntime) -> Option<String> {
    front
        .quest_popup_open()
        .then(|| count_text(front, "quest_popup", &["txt_talk"]))
}

// NQP-053, IWN-089A (Q-2577): with a run the helper's `item_service` event comes with the outcome. Through the frames
// neither the outcome's text nor the helper's line shows; on the frame after the last the text prints and the helper
// speaks, keyed by the outcome's animation, for a success (outcome 4) and a failure (outcome 5) alike.
#[test]
fn iwn_089a_q2577_with_a_run_the_helper_speaks_on_the_frame_the_text_prints() {
    for (outcome, text, said, what) in [
        (4, "Service complete", HELPER_SUCCESS, "success"),
        (5, "Move refused", HELPER_FAILURE, "failure"),
    ] {
        let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, outcome);
        let (mut front, mut clock, log) = start_run_with(run_script(vec![(0, reply)]), RUN, helper_rows);
        stage(&mut front, &mut clock);
        assert_eq!(helper_says(&front), None, "{what}: before sending");
        click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
        assert_eq!(
            item_messages(&log),
            vec![service_request(0, ServiceAction::Perform)],
            "{what}"
        );
        wait_for_reply(&mut front, &mut clock, what);
        for step in 0..RUN_FRAMES.len() * 6 {
            assert_eq!(run_frames_shown(&front), [step / 6], "{what} step {step}");
            assert_eq!(lines(&front, text), 0, "{what} step {step}: no text yet");
            assert_eq!(
                helper_says(&front),
                None,
                "{what} step {step}: the helper waits for the run"
            );
            clock.run(&mut front);
        }
        assert!(run_frames_shown(&front).is_empty(), "{what}: the run is over");
        assert_eq!(
            lines(&front, text),
            1,
            "{what}: the text prints after the last frame"
        );
        assert_eq!(
            helper_says(&front).as_deref(),
            Some(said),
            "{what}: the helper speaks on the same frame"
        );
        for step in 0..12 {
            clock.run(&mut front);
            assert_eq!(lines(&front, text), 1, "{what} after the run, step {step}");
            assert_eq!(
                helper_says(&front).as_deref(),
                Some(said),
                "{what} after the run, step {step}"
            );
        }
    }
}

// NQP-053, IWN-089A (Q-2577): closing the window during a run ends it: the server's close lands a few frames into the
// run, and the helper speaks at once, on the frame the outcome's text prints.
#[test]
fn iwn_089a_q2577_closing_during_a_run_raises_the_helper_event_at_once() {
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 4);
    let close = ServerMessage::NpcWindowClose {
        npc: NPC,
        window: NpcWindow::Service,
        code: None,
        detail: None,
    };
    let (mut front, mut clock, _log) =
        start_run_with(run_script(vec![(0, reply), (3, close)]), RUN, helper_rows);
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    wait_for_reply(&mut front, &mut clock, "close");
    let mut steps = 0;
    while service_open(&front) {
        assert!(
            !run_frames_shown(&front).is_empty(),
            "step {steps}: the run plays"
        );
        assert_eq!(lines(&front, "Service complete"), 0, "step {steps}");
        assert_eq!(helper_says(&front), None, "step {steps}: the helper waits");
        steps += 1;
        assert!(steps < RUN_FRAMES.len() * 6, "the window closes during the run");
        clock.run(&mut front);
    }
    assert!(steps > 0, "the run had begun");
    assert_eq!(
        lines(&front, "Service complete"),
        1,
        "the text prints at the close"
    );
    assert_eq!(
        helper_says(&front).as_deref(),
        Some(HELPER_SUCCESS),
        "the helper speaks at the close"
    );
    for step in 0..30 {
        clock.run(&mut front);
        assert_eq!(
            helper_says(&front).as_deref(),
            Some(HELPER_SUCCESS),
            "after the close, step {step}"
        );
    }
}

// NQP-053 (Q-2577): without a run nothing changes: the helper speaks when the reply arrives, on the frame its outcome's
// text prints, while IWN-089's frames for it still show.
#[test]
fn nqp_053_q2577_without_a_run_the_helper_speaks_when_the_reply_arrives() {
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 4);
    // Without a roulette or a run, `btn_ok` performs and IWN-089's covers and frames play.
    let settings = SETTINGS.replace("roulette = { '100' = [100, 501, 502] }", "");
    assert_ne!(settings, SETTINGS);
    let (mut front, mut clock, log) = start_shaped(
        run_script(vec![(0, reply)]),
        false,
        &settings,
        "0.016666667",
        helper_rows,
    );
    run_until(&mut front, &mut clock, service_open);
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    assert_eq!(
        item_messages(&log),
        vec![service_request(0, ServiceAction::Perform)]
    );
    let mut waited = 0;
    while lines(&front, "Service complete") == 0 {
        assert_eq!(helper_says(&front), None, "frame {waited}: before the reply");
        waited += 1;
        assert!(waited < 30, "no reply");
        clock.run(&mut front);
    }
    assert_eq!(
        helper_says(&front).as_deref(),
        Some(HELPER_SUCCESS),
        "the helper speaks with the reply"
    );
    assert!(legacy_shown(&front), "before the reply's frames are over");
}

// NQP-053 (Q-2577): a refused reply never raises the helper's event, with a run or without one, though its outcome
// byte names an outcome with an animation.
#[test]
fn nqp_053_q2577_a_refused_reply_never_speaks() {
    let refusal = service_result(0, ServiceAction::Perform, ItemCode::Failed, 4);
    let plain = SETTINGS.replace("roulette = { '100' = [100, 501, 502] }", "");
    for (run, what) in [(true, "run"), (false, "no run")] {
        let script = run_script(vec![(0, refusal.clone())]);
        let (mut front, mut clock, log) = if run {
            start_run_with(script, RUN, helper_rows)
        } else {
            start_shaped(script, false, &plain, "0.016666667", helper_rows)
        };
        run_until(&mut front, &mut clock, service_open);
        stage(&mut front, &mut clock);
        click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
        assert_eq!(
            item_messages(&log),
            vec![service_request(0, ServiceAction::Perform)],
            "{what}"
        );
        for step in 0..60 {
            assert_eq!(helper_says(&front), None, "{what} step {step}");
            clock.run(&mut front);
        }
        assert!(enabled(&front, "btn_cancel"), "{what}: the refusal was handled");
        assert_eq!(lines(&front, "Service complete"), 0, "{what}");
    }
}

/// IWN-089A (Q-2547): the run fixture's run with `fade = 5`.
fn fading_run() -> String {
    let run = RUN.replace("cover = 'img_cover' }", "cover = 'img_cover', fade = 5 }");
    assert_ne!(run, RUN);
    run
}

/// The frames of a run of `count` frames that show.
fn frames_shown_of(front: &FrontRuntime, count: usize) -> Vec<usize> {
    (0..count).filter(|&frame| run_frame(front, frame)).collect()
}

// IWN-089A (Q-2547): with `fade = 5`, 31 frames, `iwn.service_frame` 0.1 and the reply in at once, from sending: frame
// 1 and the cover clear at 0.0; the cover 1/5 fuller at each of 0.1 to 0.5; frame 2 at 0.6 and frame 31 at 3.5; the
// full cover alone at 3.6; the outcome (result and text) at 3.7 with the cover at 4/5, down a fifth each frame time to
// clear at 4.1, still locked; over at 4.2. Checked at every frame (six to a frame time at 60 Hz).
#[test]
fn iwn_089a_q2547_a_fade_of_5_over_31_frames_keeps_its_timeline_from_sending() {
    const FRAMES: usize = 31;
    let names: Vec<_> = (0..FRAMES)
        .map(|frame| format!("'group_img_load_{frame}'"))
        .collect();
    let run = format!(
        "run = {{ frames = [{}], group = 'group_fx', cover = 'img_cover', fade = 5 }}",
        names.join(", ")
    );
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 1);
    let (mut front, mut clock, log) = start_run_in(run_script(vec![(0, reply)]), &run, &[1; FRAMES], |_| {});
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    assert_eq!(
        item_messages(&log),
        vec![service_request(0, ServiceAction::Perform)]
    );
    // The click's release sent the request; frame n after it is n / 60 s from sending.
    for n in 1..=43 * 6 {
        clock.run(&mut front);
        let slot = n / 6;
        let frames = match slot {
            0..=5 => vec![0],
            6..=35 => vec![slot - 5],
            _ => Vec::new(),
        };
        assert_eq!(frames_shown_of(&front, FRAMES), frames, "frame {n}");
        let alpha = match slot {
            0..=5 => Some(slot as u32 * 51),
            6..=36 => Some(255),
            37..=41 => Some((41 - slot as u32) * 51),
            _ => None,
        };
        assert_eq!(cover_alpha(&mut front), alpha, "frame {n}");
        assert_eq!(run_visible(&front, "group_fx/img_cover"), slot <= 41, "frame {n}");
        let outcome = slot >= 37;
        assert_eq!(
            lines(&front, "Service complete"),
            usize::from(outcome),
            "frame {n}"
        );
        assert_eq!(icon_in(&mut front, "result").is_some(), outcome, "frame {n}");
        assert_eq!(
            enabled(&front, "btn_cancel"),
            slot >= 42,
            "frame {n}: locked to the end"
        );
    }
}

// IWN-089A (Q-2547): with a fade the first frame waits for a late reply (0.8 s, after the 0.6 s at which the second
// frame would show): it stays, and the second shows on the reply's frame, the third one frame time later; then the
// full cover stands alone for a frame time before the outcome comes.
#[test]
fn iwn_089a_q2547_a_late_reply_keeps_the_first_frame_and_brings_the_second() {
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 1);
    let (mut front, mut clock, _log) = start_run_with(run_script(vec![(24, reply)]), &fading_run(), |_| {});
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    let mut n = 0;
    loop {
        clock.run(&mut front);
        n += 1;
        assert!(n < 90, "no reply");
        if run_frames_shown(&front) != [0] {
            break;
        }
        assert_eq!(lines(&front, "Service complete"), 0, "frame {n}");
    }
    assert!(
        n > 36,
        "frame {n}: the second frame waits for the reply, past 0.6 s"
    );
    assert!(n <= 56, "frame {n}: the reply is due at 0.8 s");
    assert_eq!(
        run_frames_shown(&front),
        [1],
        "the second frame shows with the reply"
    );
    assert_eq!(cover_alpha(&mut front), Some(255));
    run_frames(&mut front, &mut clock, 6);
    assert_eq!(run_frames_shown(&front), [2], "one frame time later");
    run_frames(&mut front, &mut clock, 6);
    assert!(run_frames_shown(&front).is_empty(), "the cover alone");
    assert_eq!(cover_alpha(&mut front), Some(255));
    assert_eq!(lines(&front, "Service complete"), 0, "not yet");
    run_frames(&mut front, &mut clock, 6);
    assert_eq!(cover_alpha(&mut front), Some(204), "the first step back");
    assert_eq!(lines(&front, "Service complete"), 1, "the outcome comes with it");
}

// IWN-089A (Q-2547): a reply without an animation that lands during a fade-in (0.2 s after sending, the first frame
// showing and the cover part full) ends the run at once: on its frame no frame shows, the group and cover are hidden,
// the lock is gone and its result shows.
#[test]
fn iwn_089a_q2547_a_reply_without_an_animation_ends_the_fade_in_at_once() {
    let reply = service_result(0, ServiceAction::Perform, ItemCode::Ok, 3);
    let (mut front, mut clock, _log) = start_run_with(run_script(vec![(6, reply)]), &fading_run(), |_| {});
    stage(&mut front, &mut clock);
    click_at(&mut front, &mut clock, SERVICE, "btn_ok", MouseButton::Left);
    let mut n = 0;
    loop {
        clock.run(&mut front);
        n += 1;
        assert!(n < 40, "no reply");
        if icon_in(&mut front, "result").is_some() {
            break;
        }
        assert_eq!(run_frames_shown(&front), [0], "frame {n}: the fade-in");
        assert!(!enabled(&front, "btn_cancel"), "frame {n}: locked");
    }
    assert!(
        n > 6,
        "frame {n}: the reply lands during the fade-in, the cover part full"
    );
    assert!(run_frames_shown(&front).is_empty(), "frame {n}");
    assert!(!run_visible(&front, "group_fx"), "frame {n}");
    assert!(!run_visible(&front, "group_fx/img_cover"), "frame {n}");
    assert_eq!(cover_alpha(&mut front), None, "frame {n}");
    assert!(enabled(&front, "btn_cancel"), "frame {n}: unlocked");
}

// IWN-089A (Q-2544): without a fade the cover draws full from the reply through the last frame, and is gone with the
// frames on the frame after it, when the outcome comes; the lock ends there too.
#[test]
fn iwn_089a_q2544_without_a_fade_the_cover_is_full_and_gone_with_the_last_frame() {
    let (mut front, mut clock) = perform_run(1, "no fade");
    for step in 0..RUN_FRAMES.len() * 6 {
        assert_eq!(cover_alpha(&mut front), Some(255), "step {step}");
        assert_eq!(lines(&front, "Service complete"), 0, "step {step}");
        clock.run(&mut front);
    }
    assert!(run_frames_shown(&front).is_empty());
    assert_eq!(cover_alpha(&mut front), None);
    assert!(!run_visible(&front, "group_fx/img_cover"));
    assert!(enabled(&front, "btn_cancel"));
    assert_eq!(lines(&front, "Service complete"), 1);
}
