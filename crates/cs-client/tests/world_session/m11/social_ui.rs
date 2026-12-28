//! Client-side acceptance checks driven through a scripted world session.

use cs_client::{
    front::FrontRuntime,
    session::messages::{ChatChannel, ClientMessage, EntityKind},
};
use cs_engine::frame::FrameLoop;
use cs_formats::layout::{self, AreaKind, Entry, Font, LayoutNode, NodeKind, Text, registry};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, TextEvent,
};
use cs_profile::{MemorySource, ProfileSource};
use cs_ui::{controls::ControlState, tree::UiNode, windows::WindowId};

use super::{M11, OWN, Reply, WorldRequest, WorldScript, layout_node};
use crate::{PickFixture, Recording, click_target, movement_session_from, run_until, target_spawn};

const REMOTE: u32 = 11;
const SENT: u64 = 1_709_164_800;

fn text_spec() -> Text {
    toml::from_str("font = { role = 'ui', size = 12 }").unwrap()
}

fn node(id: &str, rect: [i32; 4], kind: NodeKind) -> LayoutNode {
    let mut node = layout_node(id, kind, vec![]);
    node.rect = rect;
    node
}

fn pane(id: &str, rect: [i32; 4], children: Vec<LayoutNode>) -> LayoutNode {
    let mut root = node(id, rect, NodeKind::Window { styles: vec![] });
    root.children = children;
    root
}

fn button(id: &str, x: i32, y: i32) -> LayoutNode {
    node(
        id,
        [x, y, x + 29, y + 19],
        NodeKind::Button {
            mode: Default::default(),
            hit: None,
        },
    )
}

fn field(id: &str, x: i32, y: i32, width: i32) -> LayoutNode {
    node(id, [x, y, x + width, y + 19], NodeKind::Text(text_spec()))
}

fn entry(id: &str, y: i32) -> LayoutNode {
    node(
        id,
        [5, y, 145, y + 19],
        NodeKind::Entry(Entry {
            text: text_spec(),
            password: false,
            digits: false,
            multi_line: false,
            auto_scroll: false,
            replace_on_first_key: false,
            max_bytes: 512,
        }),
    )
}

fn image(id: &str, rect: [i32; 4]) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Image {
            texture: None,
            uv: [0.0; 4],
            animated: false,
            fps: 0.0,
        },
    )
}

fn list(id: &str, rect: [i32; 4]) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::List {
            font: Font {
                role: "ui".into(),
                size: 12.0,
                bold: false,
                italic: false,
            },
            row_colour: u32::MAX,
        },
    )
}

fn area(id: &str, rect: [i32; 4]) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Area {
            area_kind: AreaKind::Number(0),
        },
    )
}

fn source() -> MemorySource {
    let hud = cs_testdata::hud::HUD
        .replace("arg = \"inventory\"", "arg = \"mail\"")
        .replace(
            "action = \"emote\", arg = 9, off_zones = [14]",
            "action = \"social\", arg = \"room_create\"",
        );
    let mut source = cs_testdata::hud::source(&hud, false).unwrap();
    source.insert(
        cs_profile::MANIFEST_ID,
        "name='test-social'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','social']",
    );
    source.insert(
        "profile/social.toml",
        r#"
[menu]
open_when = "player_ally & !unknown"
dynamic = [
    { label = "menu.test.dynamic", action = "friend_add", when = "unknown | player_ally & !me:room" },
    { label = "menu.test.dynamic", action = "none", when = "me:unknown" },
]
fixed = [{ control = "btn_fixed", action = "none", shown = false }]
[mail]
page_size = 1
[whisper]
clear_on_zone = false
[social]
windows.friends.ids = { List_Friends = "names_list" }
results = [
    { action = "friend_add", code = "no_target", text = "social.test.no_target" },
    { action = "*", code = "offline", text = "social.test.offline" },
]
"#,
    );
    source.insert("strings/en/menu.toml", r#""menu.test.dynamic" = "Add contact""#);
    source.insert(
        "strings/en/social.toml",
        r#"
"social.test.no_target" = "Select a player"
"social.test.offline" = "{name} ({amount})"
"social.test.detail" = "Detail {first} {first} {second}"
"#,
    );
    source.insert(
        "strings/en/mail.toml",
        r#"
"mail.count_text" = "{count} / {max}"
"mail.page_text" = "{page} of {pages}"
"mail.sender_text" = "From {name}"
"mail.date_text" = "{year}/{yy}/{month}/{day} ({date})"
"mail.history_date_text" = "{date}"
"mail.days_text" = "{days} days"
"mail.alarm_text" = "New letter"
"mail.alarm_name" = "For {name}"
"mail.reply_subject" = "Re {subject}"
"mail.sent_text" = "Sent"
"#,
    );
    source.insert(
        "strings/en/rooms.toml",
        r#"
"rooms.count_text" = "{count}/{max}"
"rooms.event.joined" = "Joined {name}"
"rooms.spam_text" = "Wait"
"#,
    );
    source.insert(
        "strings/en/names.toml",
        r#"
"names.character.start" = "New name"
"names.character.taken" = "In use"
"names.character.invalid" = "Try another"
"names.character.confirm" = "Apply change?"
"names.character.ok" = "Changed to {name}"
"names.invalid" = "Invalid"
"names.too_long" = "Too long"
"#,
    );
    let bytes = source
        .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut registry: toml::Table = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let menu = vec![
        image("img_head", [0, 0, 110, 20]),
        pane(
            "base_dynamic",
            [0, 20, 110, 60],
            vec![
                image("img_dynamic00", [0, 0, 110, 20]),
                image("img_dynamic01", [0, 20, 110, 40]),
                button("btn_dynamic00", 0, 0),
                button("btn_dynamic01", 0, 20),
            ],
        ),
        pane("base_default", [0, 60, 110, 80], vec![button("btn_fixed", 0, 0)]),
    ];
    let received = pane(
        "group_receive_item",
        [0, 25, 190, 120],
        vec![
            pane(
                "group_mail00",
                [0, 0, 190, 40],
                vec![
                    field("str_subject", 0, 0, 85),
                    field("str_sendretext", 85, 0, 90),
                    field("str_date", 0, 19, 190),
                    field("str_eliminateday", 120, 0, 60),
                    area("area_mail", [0, 0, 190, 40]),
                ],
            ),
            field("str_page", 65, 42, 80),
            field("str_mailcount", 0, 42, 60),
            button("btn_pre", 124, 42),
            button("btn_next", 155, 42),
            button("btn_remove_item", 32, 65),
            button("btn_mailsend", 64, 65),
            button("btn_close", 96, 65),
        ],
    );
    let delete = pane(
        "group_remove_item",
        [0, 25, 190, 120],
        vec![
            pane(
                "group_remove_mail00",
                [0, 0, 190, 40],
                vec![
                    field("str_remove_subject", 0, 0, 70),
                    field("str_remove_date", 0, 19, 90),
                    area("area_remove_mail", [40, 0, 190, 40]),
                    button("btn_check", 0, 0),
                ],
            ),
            button("btn_remove_check_all", 0, 42),
            button("btn_remove_delete", 33, 42),
            field("str_remove_page", 75, 42, 70),
            button("btn_receive_item", 0, 65),
            button("btn_mailsend", 64, 65),
            button("btn_remove_close", 96, 65),
        ],
    );
    let send = pane(
        "group_mailsend",
        [0, 25, 190, 150],
        vec![
            entry("edit_receivername", 0),
            entry("edit_subject", 22),
            entry("edit_text", 44),
            button("btn_mailsend", 120, 92),
            field("str_mailmoney", 0, 92, 100),
            button("btn_receive_item", 0, 65),
            button("btn_remove_item", 32, 65),
            button("btn_close", 96, 65),
        ],
    );
    let windows = [
        (
            "friends",
            [0, 0, 220, 168],
            vec![
                list("names_list", [0, 0, 110, 90]),
                list("List_Blocked", [115, 0, 220, 90]),
                button("Btn_Refresh", 0, 97),
                button("Btn_Add", 32, 97),
                button("Btn_Delete", 64, 97),
                button("Btn_Whisper", 96, 97),
                button("Btn_Block", 128, 97),
                button("Btn_Unblock", 160, 97),
            ],
            false,
        ),
        ("player_menu", [0, 0, 110, 80], menu, false),
        (
            "whisper_open",
            [0, 0, 180, 110],
            vec![
                field("exit_id", 35, 0, 60),
                button("btn_bar", 0, 0),
                button("btn_hide", 115, 0),
                button("btn_close", 148, 0),
                node("exit_chat", [1, 24, 175, 72], NodeKind::Text(text_spec())),
                entry("edit_chat", 78),
                button("btn_chat", 148, 78),
            ],
            true,
        ),
        (
            "whisper_folded",
            [0, 0, 120, 22],
            vec![
                button("btn_bar", 0, 0),
                field("exit_id", 33, 0, 55),
                button("btn_open", 90, 0),
            ],
            true,
        ),
        ("mail", [0, 0, 191, 175], vec![received, delete, send], false),
        (
            "mail_read",
            [0, 0, 150, 160],
            vec![
                field("str_mailsubject", 0, 0, 120),
                field("str_sendername", 0, 20, 120),
                node("str_mailtext", [0, 40, 145, 100], NodeKind::Text(text_spec())),
                button("btn_receive_item", 0, 120),
                button("btn_remail", 32, 120),
                button("btn_close", 64, 120),
            ],
            false,
        ),
        (
            "mail_alarm",
            [0, 0, 150, 80],
            vec![
                field("str_text", 0, 0, 149),
                field("str_username", 0, 22, 149),
                button("btn_ok", 0, 44),
            ],
            false,
        ),
        (
            "room_create",
            [0, 0, 155, 120],
            vec![
                entry("edit_room_name", 1),
                entry("edit_limit", 22),
                entry("edit_password", 43),
                button("btn_ok", 0, 70),
                button("btn_cancel", 32, 70),
            ],
            false,
        ),
        (
            "room",
            [0, 0, 215, 160],
            vec![
                field("text_room_name", 0, 0, 85),
                field("text_user_now_count", 85, 0, 75),
                button("btn_cancel", 165, 0),
                button("btn_small", 165, 24),
                node("text_chat", [0, 24, 120, 90], NodeKind::Text(text_spec())),
                node("exit_user_name", [120, 24, 160, 90], NodeKind::Text(text_spec())),
                entry("edit_chat", 96),
                entry("exit_room_secret", 125),
                button("btn_secret_change", 165, 125),
            ],
            false,
        ),
        (
            "room_title",
            [0, 0, 100, 22],
            vec![
                field("str_room_name", 0, 0, 78),
                image("img_secret", [80, 0, 100, 20]),
            ],
            true,
        ),
        (
            "room_enter",
            [0, 0, 155, 95],
            vec![
                field("str_room_name", 0, 0, 149),
                entry("edit_secret_num", 24),
                button("bt_ok", 0, 50),
                button("bt_cancel", 33, 50),
            ],
            false,
        ),
        (
            "name_change",
            [0, 0, 150, 85],
            vec![
                field("text_explanation", 0, 0, 145),
                entry("edit_id", 22),
                button("btn_ok", 0, 50),
                button("btn_cancel", 32, 50),
            ],
            false,
        ),
        (
            "name_change_confirm",
            [0, 0, 150, 60],
            vec![
                field("text_01", 0, 0, 145),
                button("btn_ok", 0, 23),
                button("btn_cancel", 32, 23),
            ],
            false,
        ),
        (
            "name_change_ok",
            [0, 0, 150, 60],
            vec![field("text_01", 0, 0, 145), button("btn_ok", 0, 23)],
            false,
        ),
    ];
    for (name, rect, children, template) in windows {
        let asset = format!("ui/social-test/{name}.cslayout");
        registry.insert(
            name.into(),
            toml::Value::Table(toml::Table::from_iter([
                ("layout".into(), toml::Value::String(asset.clone())),
                ("template".into(), toml::Value::Boolean(template)),
            ])),
        );
        source.insert(
            asset,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: pane("root", rect, children),
            })
            .unwrap(),
        );
    }
    for name in ["hp_bar", "task_bar", "hotkeys", "chat", "info_box"] {
        let window = registry.get_mut(name).unwrap().as_table_mut().unwrap();
        window
            .entry("styles")
            .or_insert_with(|| toml::Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap()
            .push(toml::Value::String("keep_on_hide_all".into()));
    }
    source.insert(registry::ASSET_ID, toml::to_string(&registry).unwrap());
    source
}

fn session(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    let (mut front, mut clock, log) = movement_session_from(script, &source(), |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    (front, clock, log)
}

fn id(front: &FrontRuntime, name: &str) -> WindowId {
    front.ui.windows.named_window(name).unwrap()
}

fn shown(front: &FrontRuntime, name: &str) -> bool {
    front.ui.windows.window(id(front, name)).unwrap().visible()
}

fn control<'a>(front: &'a FrontRuntime, name: &str, path: &str) -> &'a UiNode {
    let window = front.ui.windows.window(id(front, name)).unwrap();
    let node = front
        .hud()
        .unwrap()
        .m11_control(name, path)
        .or_else(|| window.tree.find(path.split('/')))
        .or_else(|| {
            window
                .tree
                .visible_nodes()
                .find_map(|(id, node)| (node.control_id == path).then_some(id))
        });
    assert!(node.is_some(), "missing {name}/{path}");
    let node = node.unwrap();
    window.tree.node(node).unwrap()
}

fn point(node: &UiNode) -> CursorPosition {
    let [l, t, r, b] = node.rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn click_at(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
}

fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, path: &str) {
    click_at(front, clock, point(control(front, name, path)));
}

fn write(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, path: &str, text: &str) {
    let id = id(front, name);
    let node = front.hud().unwrap().m11_control(name, path).unwrap();
    front.ui.windows.focus(id);
    let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
    tree.node_mut(node).unwrap().text = Some(String::new());
    tree.focus_entry(Some(node));
    front.queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    clock.run(front);
}

fn key(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, key: NamedKey) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(key),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

fn requests(recording: &Recording) -> Vec<M11> {
    recording
        .requests()
        .iter()
        .filter_map(|record| match &record.request {
            WorldRequest::M11(message) => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn push_result(
    action: super::SocialAction,
    code: super::SocialCode,
    name: Option<&str>,
    amount: Option<u64>,
) -> Reply {
    Reply::SocialResult {
        action,
        code,
        name: name.map(str::to_owned),
        amount,
        ids: vec![],
        detail: None,
    }
}

#[test]
fn t_csc_101_non_hostile_other_nation_menu_stops_after_a_matching_cutoff() {
    let mut source = source();
    let path = "profile/social.toml";
    let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let values = values.replace("player_ally & !unknown", "!hostile").replace(
        r#"{ label = "menu.test.dynamic", action = "friend_add", when = "unknown | player_ally & !me:room" },
    { label = "menu.test.dynamic", action = "none", when = "me:unknown" },"#,
        r#"{ label = "menu.test.dynamic", action = "none", when = "player_ally", stop_when = "player_enemy" },
    { label = "menu.test.dynamic", action = "friend_add" },
    { label = "menu.test.dynamic", action = "none", stop_when = "player_enemy & !me:gm" },
    { label = "menu.test.dynamic", action = "none" },"#,
    );
    source.insert(path, values);
    let script = WorldScript::new(OWN).at(0, target_spawn(REMOTE, EntityKind::Player, 2.0, 3.0, 2, 0));
    let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    let mut picks = PickFixture::default();
    picks.body(REMOTE, true, false);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 790.0);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 790.0);
    assert!(shown(&front, "player_menu"));
    assert!(!control(&front, "player_menu", "btn_dynamic00").hidden);
    assert!(control(&front, "player_menu", "btn_dynamic01").hidden);
}

#[test]
fn t_csc_09_m11_player_menu_fills_slots_clamps_and_dispatches_to_selected_player() {
    let script = WorldScript::new(OWN).at(0, target_spawn(REMOTE, EntityKind::Player, 2.0, 3.0, 1, 0));
    let (mut front, mut clock, log) = session(script);
    let mut picks = PickFixture::default();
    picks.body(REMOTE, true, false);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 790.0);
    let target = front.world_entities().unwrap().get(REMOTE).unwrap().name.clone();
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 790.0);
    assert!(shown(&front, "player_menu"));
    let id = id(&front, "player_menu");
    let [l, t, r, b] = front.ui.windows.window(id).unwrap().rect();
    assert_eq!((l, r, b - t), (690, 800, 60));
    assert!(!control(&front, "player_menu", "btn_dynamic00").hidden);
    assert!(control(&front, "player_menu", "btn_dynamic01").hidden);
    assert!(control(&front, "player_menu", "base_default/btn_fixed").hidden);
    assert_eq!(control(&front, "player_menu", "base_default").rect[1], t + 40);
    click(&mut front, &mut clock, "player_menu", "btn_dynamic00");
    assert!(requests(&log).contains(&M11::FriendAdd { name: target }));
    assert!(!shown(&front, "player_menu"));
    assert_eq!(front.ui.windows.window(id).unwrap().rect()[3] - t, 80);
}

/// INP-052 (Q-2476): a right press on the selected player opens the player menu and a second one closes it, though
/// the player's look has no collision part (as no player look has): the coarse pick finds a player by its bounding box.
#[test]
fn inp_052_q2476_a_right_press_toggles_the_player_menu_of_a_player_without_a_collision_part() {
    use cs_client::world::pick::{PickHits, Selection};
    use cs_world::movement::Vec3;

    let script = WorldScript::new(OWN).at(0, target_spawn(REMOTE, EntityKind::Player, 2.0, 3.0, 1, 0));
    let (mut front, mut clock, _) = session(script);
    let mut picks = PickFixture::default();
    // Q-2476: the box is hit; there is no collision part to hit.
    picks.bodies.insert(
        REMOTE,
        PickHits {
            bounds: Some(Vec3::ONE),
            detail: Some(Vec3::ONE),
            ..PickHits::default()
        },
    );
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 790.0);
    assert_eq!(front.world_target(), Some(Selection::Entity(REMOTE)));
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 790.0);
    assert!(
        shown(&front, "player_menu"),
        "the first right press opens the menu"
    );
    // The cursor moves off the menu, and no window is under it, so that the press reaches the world.
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 100.0, y: 400.0 }));
    crate::target_step(&mut front, &mut clock, &mut picks);
    assert!(shown(&front, "player_menu"), "moving the cursor leaves it open");
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 100.0);
    assert!(!shown(&front, "player_menu"), "the second right press closes it");
    assert_eq!(front.world_target(), Some(Selection::Entity(REMOTE)));
}

/// INP-087, INP-078 (Q-1599): starting auto-run keeps the player menu (a `hide_on_move`
/// window) open; a forward command closes it.
#[test]
fn q_1599_auto_run_keeps_the_player_menu_open_and_w_closes_it() {
    let mut source = source();
    source.insert(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction = 'move_forward'\nkeys = ['KeyW']\n[[bind]]\naction = 'auto_run'\nkeys = ['KeyE']",
    );
    let script = WorldScript::new(OWN).at(0, target_spawn(REMOTE, EntityKind::Player, 2.0, 3.0, 1, 0));
    let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    let mut picks = PickFixture::default();
    picks.body(REMOTE, true, false);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 790.0);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 790.0);
    assert!(shown(&front, "player_menu"));
    picks.bodies.clear();
    crate::key(&mut front, KeyCode::KeyE, true);
    crate::target_step(&mut front, &mut clock, &mut picks);
    crate::key(&mut front, KeyCode::KeyE, false);
    crate::target_step(&mut front, &mut clock, &mut picks);
    assert!(front.world_controls().unwrap().mover.auto_run);
    assert!(shown(&front, "player_menu"), "auto-run keeps the menu open");
    crate::key(&mut front, KeyCode::KeyW, true);
    crate::target_step(&mut front, &mut clock, &mut picks);
    assert!(!shown(&front, "player_menu"), "W closes it");
}

#[test]
fn t_csc_10_t_csc_01_m11_friend_status_blocks_refresh_gate_and_results() {
    use super::{FriendEntry, SocialAction::FriendAdd, SocialCode::Offline};

    let script = WorldScript::new(OWN)
        .on_send(
            M11::FriendListRequest {},
            [(
                0,
                Reply::FriendList {
                    friends: vec![
                        FriendEntry {
                            name: "Zulu".into(),
                            online: false,
                            party: false,
                        },
                        FriendEntry {
                            name: "alpha".into(),
                            online: true,
                            party: true,
                        },
                    ],
                },
            )],
        )
        .on_send(
            M11::FriendListRequest {},
            [(0, Reply::FriendList { friends: vec![] })],
        )
        .at(
            0,
            Reply::BlockList {
                names: vec!["Quiet".into()],
            },
        )
        .at(0, push_result(FriendAdd, Offline, Some("alpha"), None))
        .at(0, push_result(FriendAdd, Offline, Some("alpha"), Some(0)))
        .at(
            0,
            Reply::SocialResult {
                action: FriendAdd,
                code: Offline,
                name: None,
                amount: None,
                ids: vec![],
                detail: Some(super::ItemDetail {
                    text: "social.test.detail".parse().unwrap(),
                    args: vec!["same".into(), "next".into()],
                }),
            },
        )
        .at(
            4,
            Reply::ChatReceive {
                channel: ChatChannel::Say,
                from_id: None,
                from: "QUIET".into(),
                text: "hidden line".into(),
                sender: None,
                to: None,
            },
        );
    let (mut front, mut clock, log) = session(script);
    front.open_window("friends", true, false).unwrap();
    for _ in 0..6 {
        clock.run(&mut front);
    }
    let ControlState::List(list) = &control(&front, "friends", "List_Friends").control else {
        panic!("missing list")
    };
    assert_eq!(
        list.rows()
            .iter()
            .map(|row| (row.text.as_str(), row.colour))
            .collect::<Vec<_>>(),
        [("alpha", 0xffff0000), ("Zulu", 0xff808080)]
    );
    let ControlState::List(blocks) = &control(&front, "friends", "List_Blocked").control else {
        panic!("missing list")
    };
    assert_eq!(blocks.rows().first().unwrap().text, "Quiet");
    assert!(
        !front
            .hud()
            .unwrap()
            .chat_lines(false)
            .any(|line| line.text.contains("hidden line"))
    );
    let info = front
        .hud()
        .unwrap()
        .chat_lines(true)
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>();
    assert!(info.contains(&"alpha ()"), "{info:?}");
    assert!(info.contains(&"alpha (0)"));
    assert!(info.contains(&"Detail same same next"));
    click(&mut front, &mut clock, "friends", "Btn_Refresh");
    assert_eq!(requests(&log), [M11::FriendListRequest {}]);
    for _ in 0..65 {
        clock.run(&mut front);
    }
    click(&mut front, &mut clock, "friends", "Btn_Refresh");
    for _ in 0..4 {
        clock.run(&mut front);
    }
    let ControlState::List(list) = &control(&front, "friends", "List_Friends").control else {
        panic!("missing list")
    };
    assert!(list.rows().is_empty());
    assert_eq!(list.selected(), None);
    click(&mut front, &mut clock, "friends", "Btn_Delete");
    assert_eq!(
        requests(&log),
        [M11::FriendListRequest {}, M11::FriendListRequest {}]
    );
}

#[test]
fn t_csc_11_m11_incoming_whisper_unfolds_sends_and_closes() {
    let script = WorldScript::new(OWN).at(
        2,
        Reply::ChatReceive {
            channel: ChatChannel::Whisper,
            from_id: None,
            from: "Example".into(),
            text: "Hello".into(),
            sender: None,
            to: None,
        },
    );
    let (mut front, mut clock, log) = session(script);
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .visible()
            .any(|(_, window)| window.name() == "whisper_folded")
    });
    let (id, bar) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "whisper_folded")
        .unwrap();
    let bar_button = bar.tree.find(["btn_bar"]).unwrap();
    assert_eq!(
        bar.tree.node(bar_button).unwrap().button_visual,
        cs_ui::tree::ButtonVisual::Pressed
    );
    for _ in 0..21 {
        clock.run(&mut front);
    }
    assert_eq!(
        front
            .ui
            .windows
            .window(id)
            .unwrap()
            .tree
            .node(bar_button)
            .unwrap()
            .button_visual,
        cs_ui::tree::ButtonVisual::Disabled
    );
    let button = front
        .ui
        .windows
        .window(id)
        .unwrap()
        .tree
        .find(["btn_open"])
        .unwrap();
    let position = point(front.ui.windows.window(id).unwrap().tree.node(button).unwrap());
    click_at(&mut front, &mut clock, position);
    let (open, window) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "whisper_open")
        .unwrap();
    let output = window
        .tree
        .node(window.tree.find(["exit_chat"]).unwrap())
        .unwrap();
    let ControlState::Text(state) = &output.control else {
        panic!("missing whisper output")
    };
    assert!(
        state
            .rows
            .as_ref()
            .unwrap()
            .iter()
            .any(|(line, _)| line.contains("Hello"))
    );
    let input = window.tree.find(["edit_chat"]).unwrap();
    front
        .ui
        .windows
        .window_mut(open)
        .unwrap()
        .tree
        .focus_entry(Some(input));
    front.queue_input(InputEvent::Text(TextEvent::Chars("Reply".into())));
    clock.run(&mut front);
    key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert!(log.messages().iter().any(|record| record.message
        == ClientMessage::ChatSend {
            to: Some("Example".into()),
            channel: ChatChannel::Whisper,
            text: "Reply".into(),
        }));
    key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(front.ui.windows.window(id).unwrap().visible());
    let bar = front.ui.windows.window(id).unwrap();
    let [left, top, _, _] = bar.rect();
    let start = point(bar.tree.node(bar_button).unwrap());
    let end = CursorPosition {
        x: start.x + 31.0,
        y: start.y - 17.0,
    };
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        position: start,
        synthetic: false,
    });
    clock.run(&mut front);
    front.queue_input(InputEvent::CursorMoved(end));
    clock.run(&mut front);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Released,
        position: end,
        synthetic: false,
    });
    clock.run(&mut front);
    let rect = front.ui.windows.window(id).unwrap().rect();
    assert_eq!([rect[0], rect[1]], [left + 31, top - 17]);
}

fn letter(id: u64, sent: u64) -> super::LetterHead {
    super::LetterHead {
        id,
        sent,
        expires: SENT + 86_401,
        from: "Sender".into(),
        subject: format!("Letter {id}"),
        kind: super::LetterKind::Player,
        read: false,
        money: 0,
        item: None,
    }
}

#[test]
fn t_csc_12_t_csc_01_m11_mail_date_page_one_and_zero_replies_and_delete() {
    use super::{SocialAction::MailDelete, SocialCode::Ok};
    let script = WorldScript::new(OWN)
        .at(
            0,
            Reply::ServerClock {
                utc: SENT,
                offset_minutes: 0,
            },
        )
        .at(
            0,
            Reply::MailNotify {
                unread: 1,
                letters: 1,
                capacity: 20,
                arrived: true,
            },
        )
        .on_send(
            M11::MailListRequest {},
            [(
                0,
                Reply::MailList {
                    capacity: 20,
                    letters: vec![letter(9, SENT)],
                },
            )],
        )
        .on_send(
            M11::MailRead { id: 9 },
            [(
                0,
                Reply::MailBody {
                    id: 9,
                    text: "First|Second".into(),
                    item: None,
                },
            )],
        )
        .on_send(
            M11::MailDelete { ids: vec![9] },
            [(
                0,
                Reply::SocialResult {
                    action: MailDelete,
                    code: Ok,
                    name: None,
                    amount: None,
                    ids: vec![9],
                    detail: None,
                },
            )],
        );
    let (mut front, mut clock, log) = crate::prepare_movement_session_with_language(
        crate::stub(script, ""),
        &source(),
        "0.05",
        "ko",
        |_| {},
    );
    crate::enter_stub_world(&mut front, &mut clock);
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    assert!(shown(&front, "mail_alarm"));
    click(&mut front, &mut clock, "mail_alarm", "btn_ok");
    click(&mut front, &mut clock, "task_bar", "btn_00");
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(shown(&front, "mail"));
    assert_eq!(
        requests(&log),
        [M11::FriendListRequest {}, M11::MailListRequest {}]
    );
    let get = |front: &FrontRuntime, path| {
        assert!(
            front.hud().unwrap().m11_control("mail", path).is_some(),
            "unbound {path}"
        );
        control(front, "mail", path)
            .text
            .clone()
            .unwrap_or_else(|| format!("<unset {path}>"))
    };
    assert_eq!(get(&front, "group_receive_item/str_page"), "1 of 1");
    assert_eq!(get(&front, "group_receive_item/str_mailcount"), "1 / 20");
    assert_eq!(
        get(&front, "group_receive_item/group_mail00/str_date"),
        "2024/24/02/29 (2024/2/29)"
    );
    click(
        &mut front,
        &mut clock,
        "mail",
        "group_receive_item/group_mail00/area_mail",
    );
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert_eq!(
        control(&front, "mail_read", "str_mailtext").text.as_deref(),
        Some("First\nSecond")
    );
    click(&mut front, &mut clock, "mail_read", "btn_close");
    assert!(!shown(&front, "mail_read"));
    assert!(shown(&front, "mail"));
    click(
        &mut front,
        &mut clock,
        "mail",
        "group_receive_item/btn_remove_item",
    );
    assert!(!control(&front, "mail", "group_remove_item").hidden);
    assert_eq!(get(&front, "group_remove_item/str_remove_page"), "1 of 1");
    assert_eq!(
        get(&front, "group_remove_item/group_remove_mail00/str_remove_date"),
        "2024/2/29"
    );
    click(
        &mut front,
        &mut clock,
        "mail",
        "group_remove_item/btn_remove_check_all",
    );
    click(
        &mut front,
        &mut clock,
        "mail",
        "group_remove_item/btn_remove_delete",
    );
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert_eq!(get(&front, "group_remove_item/str_remove_page"), "1 of 1"); // CSC-132 (Q-1837): an empty tab is page 1 of 1
    assert!(control(&front, "mail", "group_remove_item/group_remove_mail00").hidden);
    assert_eq!(
        requests(&log),
        [
            M11::FriendListRequest {},
            M11::MailListRequest {},
            M11::MailRead { id: 9 },
            M11::MailDelete { ids: vec![9] }
        ]
    );
}

#[test]
fn t_csc_13_m11_room_create_checks_events_chat_and_leave() {
    use super::{RoomEventKind::Joined, SocialAction::RoomLeave, SocialCode::Ok};
    let create = M11::RoomCreate {
        name: "Practice".into(),
        limit: 3,
        password: "12".into(),
    };
    let script = WorldScript::new(OWN)
        .on_send(
            create.clone(),
            [
                (
                    0,
                    Reply::RoomState {
                        room: 1,
                        name: "Practice".into(),
                        owner: "Fixture".into(),
                        owner_id: OWN,
                        limit: 3,
                        locked: true,
                        members: vec!["Fixture".into()],
                    },
                ),
                (
                    0,
                    Reply::RoomEvent {
                        kind: Joined,
                        name: Some("Guest".into()),
                    },
                ),
            ],
        )
        .on_send(M11::RoomLeave {}, [(0, push_result(RoomLeave, Ok, None, None))]);
    let (mut front, mut clock, log) = session(script);
    click(&mut front, &mut clock, "task_bar", "btn_05");
    assert!(shown(&front, "room_create"));
    write(
        &mut front,
        &mut clock,
        "room_create",
        "edit_room_name",
        "Practice",
    );
    write(&mut front, &mut clock, "room_create", "edit_limit", "1");
    click(&mut front, &mut clock, "room_create", "btn_ok");
    assert_eq!(requests(&log), [M11::FriendListRequest {}]);
    write(&mut front, &mut clock, "room_create", "edit_limit", "3");
    write(&mut front, &mut clock, "room_create", "edit_password", "12");
    click(&mut front, &mut clock, "room_create", "btn_ok");
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(shown(&front, "room"));
    assert_eq!(
        control(&front, "room", "text_user_now_count").text.as_deref(),
        Some("2/3")
    );
    let ControlState::Text(state) = &control(&front, "room", "text_chat").control else {
        panic!("missing room chat")
    };
    assert_eq!(state.rows.as_ref().unwrap().first().unwrap().0, "Joined Guest");
    for input in ["Hello", "hello"] {
        write(&mut front, &mut clock, "room", "edit_chat", input);
        key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    }
    click(&mut front, &mut clock, "room", "btn_cancel");
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(!shown(&front, "room"));
    assert_eq!(
        requests(&log),
        [
            M11::FriendListRequest {},
            create,
            M11::RoomSay { text: "Hello".into() },
            M11::RoomLeave {}
        ]
    );
}

#[test]
fn t_csc_14_m11_name_change_retries_confirms_and_updates_entity_and_hud() {
    use super::{
        NameChangeKind::Character,
        NameChangeReason::{Start, Taken},
        SocialAction::NameChange,
        SocialCode::Ok,
    };
    let first = M11::NameChange {
        ticket: 4,
        name: "Unavailable".into(),
    };
    let second = M11::NameChange {
        ticket: 4,
        name: "Updated".into(),
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            Reply::NameChangeOpen {
                ticket: 4,
                kind: Character,
                reason: Start,
            },
        )
        .on_send(
            first.clone(),
            [(
                0,
                Reply::NameChangeOpen {
                    ticket: 4,
                    kind: Character,
                    reason: Taken,
                },
            )],
        )
        .on_send(
            second.clone(),
            [
                (
                    0,
                    Reply::EntityName {
                        id: OWN,
                        name: "Updated".into(),
                    },
                ),
                (0, push_result(NameChange, Ok, None, None)),
            ],
        );
    let (mut front, mut clock, log) = session(script);
    assert_eq!(
        control(&front, "name_change", "text_explanation").text.as_deref(),
        Some("New name")
    );
    write(&mut front, &mut clock, "name_change", "edit_id", "%");
    assert_eq!(
        control(&front, "name_change", "edit_id").text.as_deref(),
        Some("%"),
        "focus {:?}, {:?}",
        front.ui.windows.focused_target(),
        front.state()
    );
    click(&mut front, &mut clock, "name_change", "btn_ok");
    assert_eq!(
        control(&front, "name_change_confirm", "text_01").text.as_deref(),
        Some("Invalid"),
        "{:?}",
        front.state()
    );
    click(&mut front, &mut clock, "name_change_confirm", "btn_ok");
    for (name, expected) in [("Unavailable", Some("In use")), ("Updated", None)] {
        write(&mut front, &mut clock, "name_change", "edit_id", name);
        click(&mut front, &mut clock, "name_change", "btn_ok");
        assert_eq!(
            control(&front, "name_change_confirm", "text_01").text.as_deref(),
            Some("Apply change?")
        );
        click(&mut front, &mut clock, "name_change_confirm", "btn_ok");
        for _ in 0..4 {
            clock.run(&mut front);
        }
        if let Some(expected) = expected {
            assert_eq!(
                control(&front, "name_change", "text_explanation").text.as_deref(),
                Some(expected)
            );
        }
    }
    assert_eq!(front.world_entities().unwrap().get(OWN).unwrap().name, "Updated");
    assert_eq!(front.world_player().unwrap().character.summary.name, "Updated");
    assert_eq!(
        control(&front, "hp_bar", "text_id").text.as_deref(),
        Some("Updated")
    );
    assert_eq!(
        control(&front, "name_change_ok", "text_01").text.as_deref(),
        Some("Changed to Updated")
    );
    assert_eq!(requests(&log), [M11::FriendListRequest {}, first, second]);
}

#[test]
fn t_csc_13_m11_tag_title_opens_password_dialog_within_range() {
    let mut spawn = target_spawn(REMOTE, EntityKind::Player, 0.0, 3.0, 1, 0);
    if let Reply::EntitySpawn { social, .. } = &mut spawn {
        *social = Some(super::SocialTag {
            clan: None,
            mark: 0,
            room: Some(super::SocialRoom {
                room: 3,
                title: "Lobby".into(),
                locked: true,
            }),
        });
    }
    let request = M11::RoomEnter {
        owner: REMOTE,
        password: "19".into(),
    };
    let script = WorldScript::new(OWN).at(0, spawn).on_send(
        request.clone(),
        [(
            0,
            Reply::RoomState {
                room: 3,
                name: "Lobby".into(),
                owner: "Host".into(),
                owner_id: REMOTE,
                limit: 4,
                locked: true,
                members: vec!["Host".into(), "Guest".into()],
            },
        )],
    );
    let (mut front, mut clock, log) = session(script);
    let mut picks = PickFixture::default();
    crate::target_step(&mut front, &mut clock, &mut picks);
    let (_, title) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "room_title")
        .unwrap();
    let root = title.tree.root().unwrap();
    let point = point(title.tree.node(root).unwrap());
    assert_eq!(
        title
            .tree
            .node(title.tree.find(["str_room_name"]).unwrap())
            .unwrap()
            .text
            .as_deref(),
        Some("Lobby")
    );
    front.input.frame.mouse.cursor = Some(point);
    front.input.frame.mouse.left.double = true;
    front.step_world_with_picks(&crate::FlatWorld, &mut picks, crate::VIEWPORT, None);
    assert!(shown(&front, "room_enter"));
    assert_eq!(
        control(&front, "room_enter", "str_room_name").text.as_deref(),
        Some("Lobby")
    );
    write(&mut front, &mut clock, "room_enter", "edit_secret_num", "19");
    click(&mut front, &mut clock, "room_enter", "bt_ok");
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(shown(&front, "room"));
    assert_eq!(requests(&log), [M11::FriendListRequest {}, request]);
}

// Q-1842 (UIS-052): a focused OK box leaves a click outside it to the friends window, whose refresh button still
// asks for the list.
#[test]
fn uis_052_focused_box_leaves_the_friends_window_its_clicks() {
    use cs_ui::message_box::{BoxControls, BoxRequest, BoxStyle};

    let script = (0..2).fold(WorldScript::new(OWN), |script, _| {
        script.on_send(
            M11::FriendListRequest {},
            [(0, Reply::FriendList { friends: vec![] })],
        )
    });
    let (mut front, mut clock, log) = session(script);
    front.open_window("friends", true, false).unwrap();
    for _ in 0..70 {
        clock.run(&mut front);
    }
    let before = requests(&log).len();
    front.ui.messages.post(
        &front.ui.windows,
        0,
        BoxRequest {
            role: "fixture.box".into(),
            title: None,
            text: "Fixture box".into(),
            style: BoxStyle::Ok,
            prompt: false,
            ignore_keys: false,
        },
        BoxControls::default(),
    );
    let tree = &front.ui.messages.focused().unwrap().tree;
    let [l, t, r, b] = tree.node(tree.root().unwrap()).unwrap().rect;
    let refresh = point(control(&front, "friends", "Btn_Refresh"));
    assert!(l < r && t < b, "the fixture box has an area");
    assert!(
        !(f64::from(l)..f64::from(r)).contains(&refresh.x)
            || !(f64::from(t)..f64::from(b)).contains(&refresh.y),
        "the button lies outside the box"
    );
    click_at(&mut front, &mut clock, refresh);
    assert_eq!(
        requests(&log).len(),
        before + 1,
        "the click reached the friends window"
    );
    assert_eq!(requests(&log).last(), Some(&M11::FriendListRequest {}));
    assert!(front.ui.messages.focused().is_some(), "the box stays open");
}
