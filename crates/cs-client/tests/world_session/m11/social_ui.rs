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
pub(super) const SENT: u64 = 1_709_164_800;

fn text_spec() -> Text {
    toml::from_str("font = { role = 'ui', size = 12 }").unwrap()
}

pub(super) fn node(id: &str, rect: [i32; 4], kind: NodeKind) -> LayoutNode {
    let mut node = layout_node(id, kind, vec![]);
    node.rect = rect;
    node
}

pub(super) fn pane(id: &str, rect: [i32; 4], children: Vec<LayoutNode>) -> LayoutNode {
    let mut root = node(id, rect, NodeKind::Window { styles: vec![] });
    root.children = children;
    root
}

pub(super) fn button(id: &str, x: i32, y: i32) -> LayoutNode {
    node(
        id,
        [x, y, x + 29, y + 19],
        NodeKind::Button {
            mode: Default::default(),
            hit: None,
        },
    )
}

pub(super) fn field(id: &str, x: i32, y: i32, width: i32) -> LayoutNode {
    node(id, [x, y, x + width, y + 19], NodeKind::Text(text_spec()))
}

pub(super) fn entry(id: &str, y: i32) -> LayoutNode {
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

pub(super) fn area(id: &str, rect: [i32; 4]) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Area {
            area_kind: AreaKind::Number(0),
        },
    )
}

pub(super) fn source() -> MemorySource {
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

pub(super) fn id(front: &FrontRuntime, name: &str) -> WindowId {
    front.ui.windows.named_window(name).unwrap()
}

pub(super) fn shown(front: &FrontRuntime, name: &str) -> bool {
    front.ui.windows.window(id(front, name)).unwrap().visible()
}

pub(super) fn control<'a>(front: &'a FrontRuntime, name: &str, path: &str) -> &'a UiNode {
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

pub(super) fn point(node: &UiNode) -> CursorPosition {
    let [l, t, r, b] = node.rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

pub(super) fn click_at(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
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

pub(super) fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, path: &str) {
    click_at(front, clock, point(control(front, name, path)));
}

pub(super) fn write(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, path: &str, text: &str) {
    let id = id(front, name);
    let node = front.hud().unwrap().m11_control(name, path).unwrap();
    front.ui.windows.focus(id);
    let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
    tree.node_mut(node).unwrap().text = Some(String::new());
    tree.focus_entry(Some(node));
    front.queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    clock.run(front);
}

pub(super) fn key(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, key: NamedKey) {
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

pub(super) fn requests(recording: &Recording) -> Vec<M11> {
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

/// The social fixture with `player_menu` laid out as `menu` in a root of `height`, its `[menu]` values edited by
/// `edit`, and the menu opened on a selected player by a left and a right press on it.
fn menu_session(
    menu: Vec<LayoutNode>,
    height: i32,
    edit: impl FnOnce(String) -> String,
) -> (FrontRuntime, FrameLoop, Recording) {
    let mut source = source();
    let path = "profile/social.toml";
    let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(path, edit(values));
    source.insert(
        "ui/social-test/player_menu.cslayout",
        layout::write(&layout::Layout {
            format: layout::FORMAT_VERSION,
            design_size: [800, 600],
            root: pane("root", [0, 0, 110, height], menu),
        })
        .unwrap(),
    );
    let script = WorldScript::new(OWN).at(0, target_spawn(REMOTE, EntityKind::Player, 2.0, 3.0, 1, 0));
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    let mut picks = PickFixture::default();
    picks.body(REMOTE, true, false);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Left, 790.0);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 790.0);
    assert!(shown(&front, "player_menu"));
    (front, clock, log)
}

/// The player menu window's rectangle.
fn menu_rect(front: &FrontRuntime) -> [i32; 4] {
    front.ui.windows.window(id(front, "player_menu")).unwrap().rect()
}

/// A text control holding `literal` before the menu writes it.
fn caption(rect: [i32; 4], literal: &str) -> LayoutNode {
    let spec: Text = toml::from_str(&format!(
        "font = {{ role = 'ui', size = 12 }}\ntext = {{ literal = '{literal}' }}"
    ))
    .unwrap();
    node("", rect, NodeKind::Text(spec))
}

/// CSC-101 (Q-2500): a dynamic entry's label goes into every text below its button, here a caption and its shadow
/// under each of the button's four state pictures (normal, pressed, hover, disabled), so no state shows the layout's
/// own text.
#[test]
fn t_csc_101_q2500_dynamic_label_reaches_the_texts_under_every_state_picture() {
    let mut entry = button("btn_dynamic00", 0, 0);
    entry.rect = [0, 0, 110, 20];
    entry.children = (0..4)
        .map(|state| {
            let mut picture = image("", [0, 0, 110, 20]);
            picture.role = state;
            picture.children = vec![caption([2, 2, 108, 18], "111"), caption([3, 3, 109, 19], "111")];
            picture
        })
        .collect();
    let menu = vec![
        image("img_head", [0, 0, 110, 20]),
        pane(
            "base_dynamic",
            [0, 20, 110, 60],
            vec![
                image("img_dynamic00", [0, 0, 110, 20]),
                image("img_dynamic01", [0, 20, 110, 40]),
                entry,
                button("btn_dynamic01", 0, 20),
            ],
        ),
        pane("base_default", [0, 60, 110, 80], vec![button("btn_fixed", 0, 0)]),
    ];
    let (front, _clock, _) = menu_session(menu, 80, |values| values);
    let window = front.ui.windows.window(id(&front, "player_menu")).unwrap();
    let button = control(&front, "player_menu", "btn_dynamic00");
    assert!(!button.hidden);
    let pictures = button.children().to_vec();
    assert_eq!(pictures.len(), 4);
    for picture in pictures {
        let picture = window.tree.node(picture).unwrap();
        let texts = picture.children().to_vec();
        assert_eq!(texts.len(), 2);
        for text in texts {
            assert_eq!(
                window.tree.node(text).unwrap().text.as_deref(),
                Some("Add contact"),
                "the caption under state picture {}",
                picture.role
            );
        }
    }
}

/// Six 20 px fixed rows in `base_default` (at 60, below one shown and one unused dynamic slot), each over a row
/// picture `img_rowN`, with a picture `img_bottom` below them; `btn_default02` (in the middle) and `btn_default05`
/// (the last) hidden, `btn_default03` adding a friend.
fn gap_menu(close_gaps: bool) -> (FrontRuntime, FrameLoop, Recording) {
    let mut rows = Vec::new();
    for row in 0..6 {
        rows.push(image(&format!("img_row{row}"), [0, row * 20, 110, row * 20 + 20]));
        let mut fixed = button(&format!("btn_default0{row}"), 0, row * 20);
        fixed.rect[2] = 110;
        rows.push(fixed);
    }
    rows.push(image("img_bottom", [0, 120, 110, 130]));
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
        pane("base_default", [0, 60, 110, 190], rows),
    ];
    menu_session(menu, 190, |values| {
        values.replace(
            r#"fixed = [{ control = "btn_fixed", action = "none", shown = false }]"#,
            &format!(
                r#"close_gaps = {close_gaps}
fixed = [
    {{ control = "btn_default00", action = "none" }},
    {{ control = "btn_default01", action = "none" }},
    {{ control = "btn_default02", action = "none", shown = false }},
    {{ control = "btn_default03", action = "friend_add" }},
    {{ control = "btn_default04", action = "none" }},
    {{ control = "btn_default05", action = "none", shown = false }},
]"#
            ),
        )
    })
}

/// The tops of `paths` in the player menu, from the window's top.
fn menu_tops<const N: usize>(front: &FrontRuntime, paths: [&str; N]) -> [i32; N] {
    let top = menu_rect(front)[1];
    paths.map(|path| control(front, "player_menu", path).rect[1] - top)
}

/// CSC-102: without `menu.close_gaps` (the default) a hidden fixed row keeps its space: the other rows and pictures
/// stay where the layout puts them (below the dynamic part's shrink) and the window loses only the unused dynamic slot.
#[test]
fn t_csc_102_q2500_without_close_gaps_hidden_rows_keep_their_space() {
    let (mut front, mut clock, log) = gap_menu(false);
    assert!(control(&front, "player_menu", "base_default/btn_default02").hidden);
    assert!(control(&front, "player_menu", "base_default/btn_default05").hidden);
    let [_, top, _, bottom] = menu_rect(&front);
    assert_eq!(bottom - top, 170);
    assert_eq!(
        menu_tops(
            &front,
            [
                "base_default/btn_default03",
                "base_default/btn_default04",
                "base_default/img_bottom"
            ]
        ),
        [100, 120, 160]
    );
    for row in 0..6 {
        assert!(!control(&front, "player_menu", &format!("base_default/img_row{row}")).hidden);
    }
    click(
        &mut front,
        &mut clock,
        "player_menu",
        "base_default/btn_default03",
    );
    assert!(
        requests(&log)
            .iter()
            .any(|request| matches!(request, M11::FriendAdd { .. }))
    );
    assert!(!shown(&front, "player_menu"));
}

/// CSC-102 (Q-2500): with `menu.close_gaps` the shown rows take the tops of the rows from the first on, the
/// pictures of the two freed rows at the end hide, the picture below them moves up and the window shrinks by those
/// two rows; a click on the moved row reaches it, and closing restores the layout for the next opening.
#[test]
fn t_csc_102_q2500_close_gaps_moves_the_rows_up_and_shrinks_the_window() {
    let (mut front, mut clock, log) = gap_menu(true);
    let paths = [
        "base_default/btn_default00",
        "base_default/btn_default01",
        "base_default/btn_default03",
        "base_default/btn_default04",
        "base_default/img_bottom",
    ];
    assert!(control(&front, "player_menu", "base_default/btn_default02").hidden);
    assert!(control(&front, "player_menu", "base_default/btn_default05").hidden);
    let [_, top, _, bottom] = menu_rect(&front);
    assert_eq!(bottom - top, 130);
    assert_eq!(menu_tops(&front, paths), [40, 60, 80, 100, 120]);
    let hidden: Vec<bool> = (0..6)
        .map(|row| control(&front, "player_menu", &format!("base_default/img_row{row}")).hidden)
        .collect();
    assert_eq!(hidden, [false, false, false, false, true, true]);
    click(
        &mut front,
        &mut clock,
        "player_menu",
        "base_default/btn_default03",
    );
    assert!(
        requests(&log)
            .iter()
            .any(|request| matches!(request, M11::FriendAdd { .. }))
    );
    assert!(!shown(&front, "player_menu"));
    let [_, top, _, bottom] = menu_rect(&front);
    assert_eq!(bottom - top, 190);
    assert_eq!(menu_tops(&front, paths), [60, 80, 120, 140, 180]);
    assert!(!control(&front, "player_menu", "base_default/img_row4").hidden);

    let mut picks = PickFixture::default();
    picks.body(REMOTE, true, false);
    click_target(&mut front, &mut clock, &mut picks, MouseButton::Right, 790.0);
    assert!(shown(&front, "player_menu"));
    let [_, top, _, bottom] = menu_rect(&front);
    assert_eq!(bottom - top, 130);
    assert_eq!(menu_tops(&front, paths), [40, 60, 80, 100, 120]);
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

/// CSC-151 (Q-2581): a session already in a room, its window shown. `room_styles` are the room's registry styles;
/// `friends` gets `hides_others`. The emote `1` closes the room from the server's side.
fn room_session(room_styles: &[&str]) -> (FrontRuntime, FrameLoop, Recording) {
    use super::{RoomEventKind::Closed, SocialAction::RoomLeave, SocialCode::Ok};
    let mut source = source();
    let bytes = source
        .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut registry: toml::Table = toml::from_str(std::str::from_utf8(&bytes).unwrap()).unwrap();
    for (name, styles) in [("room", room_styles), ("friends", &["hides_others"][..])] {
        let styles = styles
            .iter()
            .map(|style| toml::Value::String((*style).into()))
            .collect();
        let window = registry.get_mut(name).unwrap().as_table_mut().unwrap();
        window.insert("styles".into(), toml::Value::Array(styles));
    }
    source.insert(registry::ASSET_ID, toml::to_string(&registry).unwrap());
    let script = WorldScript::new(OWN)
        .at(
            0,
            Reply::RoomState {
                room: 1,
                name: "Practice".into(),
                owner: "Fixture".into(),
                owner_id: OWN,
                limit: 3,
                locked: false,
                members: vec!["Fixture".into()],
            },
        )
        .on_send(M11::RoomLeave {}, [(0, push_result(RoomLeave, Ok, None, None))])
        .on_send(
            ClientMessage::Emote { action: 1 },
            [(
                0,
                Reply::RoomEvent {
                    kind: Closed,
                    name: None,
                },
            )],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(shown(&front, "room"));
    (front, clock, log)
}

fn left_room(log: &Recording) -> bool {
    requests(log).contains(&M11::RoomLeave {})
}

#[test]
fn csc_151_q_2581_escape_in_the_room_leaves_it_unless_the_room_ignores_escape() {
    for ignores in [false, true] {
        let styles: &[&str] = if ignores { &["ignores_escape"] } else { &[] };
        let (mut front, mut clock, log) = room_session(styles);
        let room = id(&front, "room");
        front.ui.windows.focus(room);
        key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
        for _ in 0..4 {
            clock.run(&mut front);
        }
        // Without the style Escape is the room's `btn_cancel`: the leave request goes, and the window hides only
        // with the room. With it nothing happens: the room and its window stay.
        assert_eq!(left_room(&log), !ignores, "ignores_escape = {ignores}");
        assert_eq!(shown(&front, "room"), ignores, "ignores_escape = {ignores}");
    }
}

#[test]
fn csc_151_q_2581_a_room_hidden_by_a_hides_others_window_shows_again_when_it_closes() {
    let (mut front, mut clock, log) = room_session(&[]);
    let friends = id(&front, "friends");
    front.ui.windows.show(friends, true);
    clock.run(&mut front);
    assert!(shown(&front, "friends"));
    assert!(!shown(&front, "room"));
    clock.run(&mut front);
    assert!(
        !shown(&front, "room"),
        "hidden while the window that hid it is open"
    );
    front.ui.windows.hide(friends);
    clock.run(&mut front);
    assert!(shown(&front, "room"), "the player is still in the room");
    assert!(!left_room(&log));
}

#[test]
fn csc_151_q_2581_a_room_left_while_hidden_does_not_show_again() {
    let (mut front, mut clock, log) = room_session(&[]);
    let friends = id(&front, "friends");
    front.ui.windows.show(friends, true);
    clock.run(&mut front);
    assert!(!shown(&front, "room"));
    front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
    for _ in 0..4 {
        clock.run(&mut front);
    }
    front.ui.windows.hide(friends);
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(!shown(&front, "room"));
    assert!(!left_room(&log));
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
    // Q-2477: the double click is the title window's own, made with the pointer.
    double_click_in_world(&mut front, &mut clock, &mut picks, point);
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

/// A session for a character named `name`, on `source`.
fn named_session(
    script: WorldScript,
    name: &str,
    source: &MemorySource,
) -> (FrontRuntime, FrameLoop, Recording) {
    let characters = crate::CHARACTERS.replace("Test Player", name);
    let port = cs_client::front::stub::StubConfig::parse(
        cs_testdata::front::login::stub(&characters, "").as_bytes(),
    )
    .unwrap()
    .into_port(3, "|")
    .unwrap()
    .with_world_script(script);
    let (mut front, mut clock, log) = crate::movement_session_with_port(port, source, "0.05", |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    (front, clock, log)
}

/// Two left clicks at `position` through the platform's pointer events, each frame also the world's step.
fn double_click_in_world(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    picks: &mut PickFixture,
    position: CursorPosition,
) {
    front.queue_input(InputEvent::CursorMoved(position));
    crate::target_step(front, clock, picks);
    for _ in 0..2 {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            front.queue_input(InputEvent::MouseButton {
                button: MouseButton::Left,
                state,
                position,
                synthetic: false,
            });
            crate::target_step(front, clock, picks);
        }
    }
}

/// The names the room window's member list shows.
fn room_members(front: &FrontRuntime) -> Vec<String> {
    match &control(front, "room", "exit_user_name").control {
        ControlState::Text(state) => state
            .rows
            .iter()
            .flatten()
            .map(|(name, _)| name.clone())
            .collect(),
        _ => Vec::new(),
    }
}

/// The shown title window over a room's owner and the centre of its rectangle.
fn room_title(front: &FrontRuntime) -> (WindowId, CursorPosition) {
    let (id, title) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "room_title")
        .unwrap();
    let [l, t, r, b] = title.rect();
    let point = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    // The title is the front window there, as it is over a player standing in the open.
    assert_eq!(
        front
            .ui
            .windows
            .visible()
            .find(|(_, window)| window.accepts_input() && window.tree.hit_root(point))
            .map(|(id, window)| (id, window.name().to_owned())),
        Some((id, "room_title".to_owned()))
    );
    (id, point)
}

// CSC-153 (Q-2477): the owner opens a room; the guest, seeing its title over the owner, double-clicks it with the
// pointer (the title window takes the press, so the world neither walks nor sees the double click), enters, and both
// see the members. The server's two sides are scripted: the owner's hears the guest join.
fn owner_and_guest_join_by_the_title(locked: bool) {
    use super::RoomEventKind::Joined;
    let password = if locked { "19" } else { "" };
    let state = |owner_id, members: &[&str]| Reply::RoomState {
        room: 3,
        name: "Lobby".into(),
        owner: "Host".into(),
        owner_id,
        limit: 4,
        locked,
        members: members.iter().map(|&name| name.into()).collect(),
    };

    // The owner.
    let create = M11::RoomCreate {
        name: "Lobby".into(),
        limit: 4,
        password: password.into(),
    };
    let script = WorldScript::new(OWN).on_send(
        create.clone(),
        [
            (0, state(OWN, &["Host"])),
            (
                30,
                Reply::RoomEvent {
                    kind: Joined,
                    name: Some("Guest".into()),
                },
            ),
        ],
    );
    let (mut host, mut host_clock, host_log) = named_session(script, "Host", &source());
    click(&mut host, &mut host_clock, "task_bar", "btn_05");
    assert!(shown(&host, "room_create"));
    write(
        &mut host,
        &mut host_clock,
        "room_create",
        "edit_room_name",
        "Lobby",
    );
    write(&mut host, &mut host_clock, "room_create", "edit_limit", "4");
    if locked {
        write(
            &mut host,
            &mut host_clock,
            "room_create",
            "edit_password",
            password,
        );
    }
    click(&mut host, &mut host_clock, "room_create", "btn_ok");
    run_until(&mut host, &mut host_clock, |front| shown(front, "room"));
    assert_eq!(room_members(&host), ["Host"]);
    assert!(requests(&host_log).contains(&create));

    // The guest.
    let mut spawn = target_spawn(REMOTE, EntityKind::Player, 0.0, 3.0, 1, 0);
    if let Reply::EntitySpawn { name, social, .. } = &mut spawn {
        *name = "Host".into();
        *social = Some(super::SocialTag {
            clan: None,
            mark: 0,
            room: Some(super::SocialRoom {
                room: 3,
                title: "Lobby".into(),
                locked,
            }),
        });
    }
    let enter = M11::RoomEnter {
        owner: REMOTE,
        password: password.into(),
    };
    let script = WorldScript::new(OWN)
        .at(0, spawn)
        .on_send(enter.clone(), [(0, state(REMOTE, &["Host", "Guest"]))]);
    let (mut guest, mut clock, log) = named_session(script, "Guest", &source());
    let mut picks = PickFixture::default();
    crate::target_step(&mut guest, &mut clock, &mut picks);
    let (title, point) = room_title(&guest);
    assert_eq!(
        guest
            .ui
            .windows
            .window(title)
            .unwrap()
            .tree
            .node(
                guest
                    .ui
                    .windows
                    .window(title)
                    .unwrap()
                    .tree
                    .find(["str_room_name"])
                    .unwrap()
            )
            .unwrap()
            .text
            .as_deref(),
        Some("Lobby")
    );
    double_click_in_world(&mut guest, &mut clock, &mut picks, point);
    assert!(
        guest.world_controls().unwrap().mover.destination.is_none(),
        "a press on the title walks nowhere"
    );
    assert!(
        shown(&guest, "room_enter"),
        "the title's double click shows room_enter"
    );
    assert_eq!(
        control(&guest, "room_enter", "str_room_name").text.as_deref(),
        Some("Lobby")
    );
    assert_eq!(!control(&guest, "room_enter", "edit_secret_num").hidden, locked);
    if locked {
        write(&mut guest, &mut clock, "room_enter", "edit_secret_num", password);
    }
    click(&mut guest, &mut clock, "room_enter", "bt_ok");
    run_until(&mut guest, &mut clock, |front| shown(front, "room"));
    assert_eq!(requests(&log), [M11::FriendListRequest {}, enter]);
    assert_eq!(room_members(&guest), ["Host", "Guest"]);

    // The owner's side hears the guest join.
    run_until(&mut host, &mut host_clock, |front| room_members(front).len() == 2);
    assert_eq!(room_members(&host), ["Host", "Guest"]);
}

// UIS-023 (Q-2253): the engine shows a room's title as a `never_focus` window, so it goes over the chat window and the
// other HUD windows but under an open inventory, which keeps the focus.
#[test]
fn csc_153_q2253_a_room_title_shows_over_the_chat_and_under_an_open_inventory() {
    let mut spawn = target_spawn(REMOTE, EntityKind::Player, 0.0, 3.0, 1, 0);
    if let Reply::EntitySpawn { social, .. } = &mut spawn {
        *social = Some(super::SocialTag {
            clan: None,
            mark: 0,
            room: Some(super::SocialRoom {
                room: 3,
                title: "Lobby".into(),
                locked: false,
            }),
        });
    }
    let (mut front, mut clock, _) = session(WorldScript::new(OWN).at(0, spawn));
    let inventory = front.open_window("inventory", false, false).unwrap();
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(inventory));
    let mut picks = PickFixture::default();
    crate::target_step(&mut front, &mut clock, &mut picks);
    let order: Vec<_> = front
        .ui
        .windows
        .visible()
        .map(|(_, window)| window.name().to_owned())
        .collect();
    let at = |name: &str| order.iter().position(|shown| shown == name);
    let (Some(inventory_at), Some(title), Some(chat)) = (at("inventory"), at("room_title"), at("chat"))
    else {
        panic!("inventory, title and chat all shown, front to back: {order:?}")
    };
    assert!(inventory_at < title && title < chat, "front to back: {order:?}");
    assert_eq!(front.ui.windows.focused(), Some(inventory));
}

#[test]
fn csc_153_q2477_owner_and_guest_join_an_open_room_by_a_double_click_on_its_title() {
    owner_and_guest_join_by_the_title(false);
}

#[test]
fn csc_153_q2477_owner_and_guest_join_a_locked_room_by_a_double_click_on_its_title() {
    owner_and_guest_join_by_the_title(true);
}

/// The physical key a character is typed with on a US layout, ignoring Shift.
fn key_code(ch: char) -> Option<KeyCode> {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ,
        KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    match ch {
        ' ' => Some(Space),
        '/' => Some(Slash),
        'a'..='z' | 'A'..='Z' => LETTERS
            .get(usize::from(ch.to_ascii_lowercase() as u8 - b'a'))
            .copied(),
        '0'..='9' => DIGITS.get(usize::from(ch as u8 - b'0')).copied(),
        _ => None,
    }
}

/// Types `text` as the platform reports it: per character a physical key press with its text, then the release, a
/// frame each. Returns the actions the key bindings gave on those frames.
pub(super) fn type_keys(front: &mut FrontRuntime, clock: &mut FrameLoop, text: &str) -> Vec<String> {
    let mut actions = Vec::new();
    for ch in text.chars() {
        let logical = if ch == ' ' {
            LogicalKey::Named(NamedKey::Space)
        } else {
            LogicalKey::Character(ch.to_string())
        };
        for state in [ButtonState::Pressed, ButtonState::Released] {
            front.queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(key_code(ch).unwrap()),
                logical: logical.clone(),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
            if state == ButtonState::Pressed {
                front.queue_input(InputEvent::Text(TextEvent::Chars(ch.to_string())));
            }
            clock.run(front);
            actions.extend(front.input.frame.actions.iter().cloned());
        }
    }
    actions
}

/// Enter pressed and released, a frame each, with the actions the key bindings gave.
pub(super) fn type_enter(front: &mut FrontRuntime, clock: &mut FrameLoop) -> Vec<String> {
    let mut actions = Vec::new();
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(KeyCode::Enter),
            logical: LogicalKey::Named(NamedKey::Enter),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
        actions.extend(front.input.frame.actions.iter().cloned());
    }
    actions
}

/// The social fixture with a `PM` command choosing a whisper partner and, for `multi_line`, a whisper window whose
/// `edit_chat` is multi-line and which has no `btn_chat`.
fn whisper_source(multi_line: bool) -> MemorySource {
    let mut source = source();
    let read = |source: &MemorySource, id: &str| {
        let bytes = source.read(id, cs_profile::MAX_FILE_BYTES).unwrap();
        std::str::from_utf8(&bytes).unwrap().to_owned()
    };
    let hud = read(&source, "profile/hud.toml").replacen(
        "cmd.list = [",
        "cmd.list = [\n  { word = \"hud.test.pm\", action = \"whisper_name\" },",
        1,
    );
    assert!(hud.contains("hud.test.pm"));
    source.insert("profile/hud.toml", hud);
    let strings = read(&source, "strings/en/hud.toml") + "\"hud.test.pm\" = \"PM\"\n";
    source.insert("strings/en/hud.toml", strings);
    if multi_line {
        let entry = node(
            "edit_chat",
            [5, 76, 175, 108],
            NodeKind::Entry(Entry {
                text: text_spec(),
                password: false,
                digits: false,
                multi_line: true,
                auto_scroll: true,
                replace_on_first_key: false,
                max_bytes: 512,
            }),
        );
        source.insert(
            "ui/social-test/whisper_open.cslayout",
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root: pane(
                    "root",
                    [0, 0, 180, 110],
                    vec![
                        field("exit_id", 35, 0, 60),
                        button("btn_bar", 0, 0),
                        button("btn_hide", 115, 0),
                        button("btn_close", 148, 0),
                        node("exit_chat", [1, 24, 175, 72], NodeKind::Text(text_spec())),
                        entry,
                    ],
                ),
            })
            .unwrap(),
        );
    }
    source
}

// CSC-124 (Q-2479, Q-2480): `/PM name`, Enter, a sentence and Enter, typed as physical keys with no click between,
// whisper the sentence to the partner: the full window shown by the command takes the keyboard focus, which the chat
// entry's closing leaves there, Enter sends from either kind of entry, and no key binding runs on the way.
fn typed_pm_then_sentence_whispers(multi_line: bool) {
    let (mut front, mut clock, log) =
        named_session(WorldScript::new(OWN), "Guest", &whisper_source(multi_line));
    type_enter(&mut front, &mut clock);
    type_keys(&mut front, &mut clock, "/PM Mica");
    type_enter(&mut front, &mut clock);
    let (open, window) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "whisper_open")
        .unwrap();
    let entry = window.tree.find(["edit_chat"]).unwrap();
    assert!(
        matches!(&window.tree.node(entry).unwrap().kind, NodeKind::Entry(spec) if spec.multi_line == multi_line)
    );
    assert_eq!(window.tree.find(["btn_chat"]).is_some(), !multi_line);
    // Every letter of the sentence has a binding in the fixture (M, I, N, F, V), so a key the entry missed would run.
    let mut actions = type_keys(&mut front, &mut clock, "Meet me in five");
    let typed = front
        .ui
        .windows
        .window(open)
        .unwrap()
        .tree
        .node(entry)
        .unwrap()
        .text
        .clone();
    assert_eq!(
        typed.as_deref(),
        Some("Meet me in five"),
        "the sentence goes into the whisper's input"
    );
    actions.extend(type_enter(&mut front, &mut clock));
    assert_eq!(
        actions,
        Vec::<String>::new(),
        "no key binding ran while typing the whisper"
    );
    let sent: Vec<_> = log
        .messages()
        .into_iter()
        .filter_map(|record| match record.message {
            message @ ClientMessage::ChatSend { .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [ClientMessage::ChatSend {
            channel: ChatChannel::Whisper,
            to: Some("Mica".into()),
            text: "Meet me in five".into(),
        }]
    );
    let window = front.ui.windows.window(open).unwrap();
    assert!(
        window
            .tree
            .node(entry)
            .unwrap()
            .text
            .as_deref()
            .unwrap_or_default()
            .is_empty(),
        "sending clears the input, no line break left in it"
    );
    assert!(front.world_controls().unwrap().mover.destination.is_none());
}

#[test]
fn csc_124_q2479_typed_pm_then_a_sentence_whispers_from_a_single_line_entry() {
    typed_pm_then_sentence_whispers(false);
}

#[test]
fn csc_124_q2480_typed_pm_then_a_sentence_whispers_from_a_multi_line_entry() {
    typed_pm_then_sentence_whispers(true);
}

/// UIS-035A (Q-2482): [`source`] whose friends page shows `List_Friends` in three rows of controls, each a group
/// `group_row{N}` with the label `str_name`, no button, and the marks `img_on`, `img_party` and `img_off` for the
/// states `online`, `party` and `offline`; `img_choice` on the selected row, and `scrollbar_list` with its up and
/// down buttons and its slider.
fn friend_rows_source() -> MemorySource {
    let mut source = source();
    let mut rows: Vec<_> = (0..3)
        .map(|row| {
            pane(
                &format!("group_row{row}"),
                [0, row * 20, 110, row * 20 + 20],
                vec![
                    image("img_on", [2, 4, 14, 16]),
                    image("img_party", [2, 4, 14, 16]),
                    image("img_off", [2, 4, 14, 16]),
                    field("str_name", 16, 0, 90),
                ],
            )
        })
        .collect();
    rows.insert(0, image("img_choice", [0, 0, 110, 20]));
    let mut up = button("btn_up", 0, 0);
    up.rect = [0, 0, 10, 10];
    let mut down = button("btn_down", 0, 50);
    down.rect = [0, 50, 10, 60];
    down.role = 1;
    let mut thumb = button("btn_thumb", 0, 0);
    thumb.rect = [0, 0, 10, 10];
    let slider = node("slider", [0, 10, 10, 50], NodeKind::Slider { vertical: true });
    let slider = LayoutNode {
        children: vec![thumb],
        ..slider
    };
    let scroll = LayoutNode {
        children: vec![up, down, slider],
        ..node(
            "scrollbar_list",
            [112, 0, 122, 60],
            NodeKind::Scrollbar { vertical: true },
        )
    };
    rows.extend([
        scroll,
        list("List_Blocked", [125, 0, 220, 90]),
        button("Btn_Refresh", 0, 97),
        button("Btn_Add", 32, 97),
        button("Btn_Delete", 64, 97),
        button("Btn_Whisper", 96, 97),
        button("Btn_Party", 128, 97),
    ]);
    source.insert(
        "ui/social-test/friends.cslayout",
        layout::write(&layout::Layout {
            format: layout::FORMAT_VERSION,
            design_size: [800, 600],
            root: pane("root", [0, 0, 220, 168], rows),
        })
        .unwrap(),
    );
    let hud = source
        .read(cs_profile::engine::hud::FILE, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let rows = (0..3)
        .map(|row| {
            format!(
                "{{label='group_row{row}/str_name',group='group_row{row}',marks={{online='group_row{row}/img_on',\
                 party='group_row{row}/img_party',offline='group_row{row}/img_off'}}}}"
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    source.insert(
        cs_profile::engine::hud::FILE,
        format!(
            "windows.friends.rows.List_Friends={{rows=[{rows}],select='img_choice'}}\n{}",
            String::from_utf8(hud).unwrap()
        ),
    );
    source
}

/// Each friend row's name and the marks it shows, `None` for a hidden row.
fn friend_rows(front: &FrontRuntime) -> Vec<Option<(String, Vec<&'static str>)>> {
    let window = front.ui.windows.window(id(front, "friends")).unwrap();
    let tree = &window.tree;
    (0..3)
        .map(|row| {
            let group = format!("group_row{row}");
            let visible = |path: &str| tree.is_visible(tree.find([group.as_str(), path]).unwrap());
            visible("str_name").then(|| {
                let name = tree
                    .node(tree.find([group.as_str(), "str_name"]).unwrap())
                    .unwrap();
                let marks = [("img_on", "on"), ("img_party", "party"), ("img_off", "off")]
                    .into_iter()
                    .filter(|(path, _)| visible(path))
                    .map(|(_, mark)| mark)
                    .collect();
                (name.text.clone().unwrap_or_default(), marks)
            })
        })
        .collect()
}

fn marked(rows: [(&str, &'static str); 3]) -> Vec<Option<(String, Vec<&'static str>)>> {
    rows.iter()
        .map(|&(name, mark)| Some((name.to_owned(), vec![mark])))
        .collect()
}

fn wheel_over(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition, steps: f32) {
    front.queue_input(InputEvent::CursorMoved(position));
    front.queue_input(InputEvent::Wheel(cs_platform::input::WheelSteps {
        x: 0.0,
        y: steps,
        source: cs_platform::input::WheelSource::Lines,
    }));
    clock.run(front);
}

/// UIS-035A (Q-2482, Q-2408), CSC-110, CSC-111: the friends page as rows, played by the pointer: five friends in three
/// rows, each row showing its friend's state mark only; the wheel and the scroll bar's buttons scroll one line, the
/// rows reused showing their new friend's mark; a press on a name selects it, `img_choice` follows it, and Party,
/// Add, Delete and Whisper act on it; a removed friend and a friend who logs off change the rows at once.
#[test]
fn csc_110_q2482_friend_rows_with_marks_select_scroll_and_act_by_pointer() {
    use cs_client::session::m10::ClientMessage as M10;

    use super::FriendEntry;

    let friend = |name: &str, online, party| FriendEntry {
        name: name.into(),
        online,
        party,
    };
    let status = |name: &str, online, removed| Reply::FriendStatus {
        name: name.into(),
        old_name: None,
        online,
        party: false,
        removed,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            M11::FriendListRequest {},
            [(
                0,
                Reply::FriendList {
                    friends: vec![
                        friend("Elm", false, false),
                        friend("Dune", true, false),
                        friend("cedar", true, true),
                        friend("Birch", true, false),
                        friend("Ash", false, false),
                    ],
                },
            )],
        )
        .on_send(
            M11::FriendRemove { name: "cedar".into() },
            [
                (0, status("cedar", true, true)),
                (0, status("Dune", false, false)),
            ],
        );
    let (mut front, mut clock, log) = movement_session_from(script, &friend_rows_source(), |_| {});
    front.resize_ui([800, 600], cs_ui::placement::UiScale::default());
    clock.run(&mut front);
    front.open_window("friends", true, false).unwrap();
    run_until(&mut front, &mut clock, |front| {
        friend_rows(front)[0]
            .as_ref()
            .is_some_and(|(name, _)| name == "Ash")
    });
    assert_eq!(
        friend_rows(&front),
        marked([("Ash", "off"), ("Birch", "on"), ("cedar", "party")])
    );
    assert!(
        !control(&front, "friends", "scrollbar_list").hidden,
        "five friends overflow three rows"
    );
    assert!(
        !front
            .ui
            .windows
            .window(id(&front, "friends"))
            .unwrap()
            .tree
            .is_visible(
                front
                    .ui
                    .windows
                    .window(id(&front, "friends"))
                    .unwrap()
                    .tree
                    .find(["img_choice"])
                    .unwrap()
            )
    );

    // The wheel over the rows scrolls one line; the rows reused show their new friends' marks.
    let over = point(control(&front, "friends", "group_row1/str_name"));
    wheel_over(&mut front, &mut clock, over, -1.0);
    assert_eq!(
        friend_rows(&front),
        marked([("Birch", "on"), ("cedar", "party"), ("Dune", "on")])
    );
    // The scroll bar's down and up buttons scroll by a line.
    click(&mut front, &mut clock, "friends", "scrollbar_list/btn_down");
    assert_eq!(
        friend_rows(&front),
        marked([("cedar", "party"), ("Dune", "on"), ("Elm", "off")])
    );
    click(&mut front, &mut clock, "friends", "scrollbar_list/btn_down");
    assert_eq!(
        friend_rows(&front)[0].as_ref().unwrap().0,
        "cedar",
        "no further than the last friend"
    );
    click(&mut front, &mut clock, "friends", "scrollbar_list/btn_up");
    assert_eq!(friend_rows(&front)[0].as_ref().unwrap().0, "Birch");

    // A press on cedar's name selects it; `img_choice` shows on its row and follows it when the wheel scrolls.
    let choice = |front: &FrontRuntime| {
        let tree = &front.ui.windows.window(id(front, "friends")).unwrap().tree;
        let node = tree.find(["img_choice"]).unwrap();
        tree.is_visible(node).then(|| tree.node(node).unwrap().rect[1])
    };
    let row_top =
        |front: &FrontRuntime, row: usize| control(front, "friends", &format!("group_row{row}")).rect[1];
    click(&mut front, &mut clock, "friends", "group_row1/str_name");
    assert_eq!(choice(&front), Some(row_top(&front, 1)));
    wheel_over(&mut front, &mut clock, over, -1.0);
    assert_eq!(friend_rows(&front)[0].as_ref().unwrap().0, "cedar");
    assert_eq!(choice(&front), Some(row_top(&front, 0)), "the selection is kept");

    // Party invites the selected friend; Add without a selected player says so; Delete removes the selected friend.
    click(&mut front, &mut clock, "friends", "Btn_Party");
    assert!(
        log.requests().iter().any(|record| matches!(
            &record.request,
            WorldRequest::M10(M10::PartyInvite { name }) if name == "cedar"
        )),
        "a party invitation for cedar"
    );
    click(&mut front, &mut clock, "friends", "Btn_Add");
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text.contains("Select a player"))
    );
    click(&mut front, &mut clock, "friends", "Btn_Delete");
    for _ in 0..3 {
        clock.run(&mut front);
    }
    assert!(requests(&log).contains(&M11::FriendRemove { name: "cedar".into() }));
    // cedar is gone and Dune has logged off: four friends, the last three shown, Dune's mark changed at once.
    assert_eq!(
        friend_rows(&front),
        marked([("Birch", "on"), ("Dune", "off"), ("Elm", "off")])
    );
    assert_eq!(choice(&front), None);

    // Whisper opens a whisper to the friend selected by a press on its name.
    click(&mut front, &mut clock, "friends", "group_row0/str_name");
    click(&mut front, &mut clock, "friends", "Btn_Whisper");
    let (_, whisper) = front
        .ui
        .windows
        .visible()
        .find(|(_, window)| window.name() == "whisper_open")
        .expect("a whisper window");
    let partner = whisper
        .tree
        .node(whisper.tree.find(["exit_id"]).unwrap())
        .unwrap();
    assert_eq!(partner.text.as_deref(), Some("Birch"));
}
