//! NQP-060–075 headless interactions through the world session stub.

use super::*;
use cs_client::{
    front::{FrontRuntime, actions::ScreenAction},
    session::messages::{ChatChannel, EntityKind},
};
use cs_engine::frame::FrameLoop;
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, TextEvent,
};
use cs_ui::{BoxAnswer, controls::ControlState};

const OWN_ID: u64 = 42;
const SCOUT: u64 = 71;
const BOARD: &str = "party_board";
const NPC_MENU: &str = "npc_menu";
const OPEN_BOARD: &str = "open_board";
const PARTY: &str = "party";
const FIELD: u16 = 14;

fn layout_child(layout: &mut String, name: &str, kind: &str, rect: [i32; 4], extra: &str) {
    writeln!(
        layout,
        "[[root.children]]\nid={name:?}\nkind={kind:?}\nrect={rect:?}\n{extra}"
    )
    .unwrap();
}

fn fixture_profile() -> cs_profile::MemorySource {
    fixture_profile_with(&[])
}

/// The fixture with the named board filters' lists (`kind`, `zone`, `level`) each inside a group of its own,
/// `group_filter_<name>`, holding a backing image `image_filter_<name>` and the list. The kind list has a
/// non-canonical ID (`list_filter_kind`) mapped by `nqp.windows.party_board.ids`.
fn fixture_profile_with(grouped: &[&str]) -> cs_profile::MemorySource {
    let mut party = String::new();
    for row in 0..3 {
        let y = row * 46;
        for (role, l, r, kind) in [
            ("static_name", 0, 90, "static"),
            ("progress_hp", 90, 155, "progress"),
            ("progress_mp", 155, 220, "progress"),
            ("class", 220, 240, "area"),
            ("btn_up", 240, 270, "button"),
            ("btn_down", 280, 310, "button"),
            ("area", 0, 220, "area"),
            ("txt_level", 0, 85, "text"),
        ] {
            let name = if row == 0 && role == "static_name" {
                "MEMBER_TOP".into()
            } else {
                format!("{role}_{row}")
            };
            let extra = match kind {
                "text" => "font={role='ui',size=12}",
                "area" => "area_kind='group'",
                _ => "",
            };
            if kind == "static" {
                layout_child(&mut party, &name, kind, [l, y, r, y + 20], "");
                party.push_str(
                    "[[root.children.children]]
id='label'
kind='text'
rect=[0,0,90,20]
font={role='ui',size=12}
",
                );
            } else {
                let rect = if role == "txt_level" {
                    [l, y + 22, r, y + 42]
                } else {
                    [l, y, r, y + 20]
                };
                layout_child(&mut party, &name, kind, rect, extra);
            }
        }
        for suffix in ["a", "b"] {
            layout_child(
                &mut party,
                &format!("progress_hp_{row}_{suffix}"),
                "progress",
                [90, y, 155, y + 20],
                "",
            );
        }
    }
    layout_child(&mut party, "btn_party", "button", [0, 142, 100, 166], "");
    let mut board = String::new();
    for (i, name) in ["kind", "zone", "level"].into_iter().enumerate() {
        let x = i as i32 * 125;
        layout_child(
            &mut board,
            &format!("btn_{name}"),
            "button",
            [x, 0, x + 35, 24],
            "",
        );
        layout_child(
            &mut board,
            &format!("text_{name}"),
            "text",
            [x + 39, 0, x + 121, 24],
            "font={role='ui',size=12}",
        );
        if grouped.contains(&name) {
            layout_child(
                &mut board,
                &format!("group_filter_{name}"),
                "window",
                [x, 110, x + 120, 174],
                "",
            );
            let list = if name == "kind" {
                "list_filter_kind".to_owned()
            } else {
                format!("list_{name}")
            };
            writeln!(
                board,
                "[[root.children.children]]\nid='image_filter_{name}'\nkind='image'\nrect=[0,0,120,64]\n\
                 texture='tex/fixture-board-back.ktx2'\nuv=[0,0,1,1]\n\
                 [[root.children.children]]\nid={list:?}\nkind='list'\nrect=[2,2,118,62]\n\
                 font={{role='ui',size=12}}"
            )
            .unwrap();
        } else {
            layout_child(
                &mut board,
                &format!("list_{name}"),
                "list",
                [x, 110, x + 120, 174],
                "font={role='ui',size=12}",
            );
        }
    }
    for (i, name) in [
        "search",
        "refresh",
        "page_down",
        "page_up",
        "auto",
        "invite",
        "whisper",
        "register",
        "cancel",
        "edit",
        "close",
        "exit",
    ]
    .into_iter()
    .enumerate()
    {
        let x = (i % 6) as i32 * 60;
        let y = 182 + (i / 6) as i32 * 32;
        layout_child(
            &mut board,
            &format!("btn_{name}"),
            "button",
            [x, y, x + 55, y + 24],
            "",
        );
    }
    layout_child(
        &mut board,
        "string_page",
        "text",
        [0, 240, 80, 264],
        "font={role='ui',size=12}",
    );
    for row in 0..2 {
        let y = 35 + row * 32;
        layout_child(
            &mut board,
            &format!("btn_{row:02}"),
            "button",
            [0, y, 390, y + 28],
            "",
        );
        for col in 0..8 {
            let x = col * 48;
            layout_child(
                &mut board,
                &format!("text_{:02}", col * 2 + row),
                "text",
                [x, y, x + 47, y + 28],
                "font={role='ui',size=12}",
            );
        }
    }
    let dialog = r#"
[[root.children]]
id='edit_message'
kind='entry'
rect=[0,30,200,60]
font={role='ui',size=12}
[[root.children]]
id='btn_ok'
kind='button'
rect=[0,70,65,94]
[[root.children]]
id='btn_cancel'
kind='button'
rect=[80,70,145,94]
"#;
    let mut registration = dialog.to_owned();
    layout_child(
        &mut registration,
        "btn_class_0",
        "button",
        [0, 0, 70, 24],
        "mode='toggle'",
    );
    layout_child(
        &mut registration,
        "btn_class_1",
        "button",
        [90, 0, 160, 24],
        "mode='toggle'",
    );
    let mut ask = String::new();
    layout_child(
        &mut ask,
        "text_msg",
        "text",
        [0, 0, 320, 40],
        "font={role='ui',size=12}",
    );
    layout_child(&mut ask, "btn_ok", "button", [0, 42, 65, 66], "");
    layout_child(&mut ask, "btn_cancel", "button", [80, 42, 145, 66], "");
    let mut bar = String::new();
    layout_child(
        &mut bar,
        "txt_name",
        "text",
        [0, 0, 200, 24],
        "font={role='ui',size=12}",
    );
    layout_child(&mut bar, "btn_bar", "button", [0, 30, 65, 54], "");
    layout_child(&mut bar, "btn_open", "button", [80, 30, 145, 54], "");
    let mut menu = String::new();
    layout_child(&mut menu, OPEN_BOARD, "button", [10, 10, 145, 34], "");
    let mut source = npc_source(&[
        (PARTY, &party),
        (BOARD, &board),
        (NPC_MENU, &menu),
        ("board_party_dialog", &registration),
        ("board_seeker_dialog", dialog),
        ("party_ask_bar", &bar),
        ("party_ask", &ask),
        ("quest_complete", progress_layout()),
    ]);
    let board_ids = if grouped.contains(&"kind") {
        "[nqp.windows.party_board.ids]\nlist_kind='list_filter_kind'\n"
    } else {
        ""
    };
    use cs_profile::ProfileSource;
    let registry_id = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(registry_id, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut registry: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    registry
        .get_mut("party_ask_bar")
        .unwrap()
        .as_table_mut()
        .unwrap()
        .insert(
            "styles".into(),
            toml::Value::Array(vec!["never_focus".into(), "always_on_top".into()]),
        );
    source.insert(registry_id, toml::to_string(&registry).unwrap());
    let hud = cs_testdata::hud::HUD.replace(
        "cmd.list = [",
        r#"chat.channels = [
 {name='say', receive=['say'], send='say'},
 {name='party', receive=['party'], send='party', prefix='%', requires='party'},
 {name='system', route='info'},
]
cmd.list = [
 {word='party.fixture.invite', action='server', arg='party_invite'},
 {word='party.fixture.invite_quiet', action='server', arg='party_invite_quiet'},
 {word='party.fixture.promote', action='server', arg='party_promote'},
 {word='party.fixture.leave', action='server', arg='party_leave'},
 {word='party.fixture.button', action='server', arg='party_button'},
 {word='party.fixture.loot', action='server', arg='party_loot'},
 {word='party.fixture.board', action='server', arg='board'},"#,
    );
    source
        .with(cs_profile::MANIFEST_ID, "name='party-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui','quests_party']")
        .with("profile/hud.toml", hud)
        .with("fonts/party-fixture.ttf", include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice())
        .with("strings/en/party.toml", r#"
"party.fixture.invite" = "invite"
"party.fixture.invite_quiet" = "invitequiet"
"party.fixture.promote" = "promote"
"party.fixture.leave" = "leaveparty"
"party.fixture.button" = "partybutton"
"party.fixture.loot" = "loot"
"party.fixture.board" = "recruit"
"party.fixture.open_board" = "Open party board"
"party.fixture.field" = "Field"
"party.fixture.low" = "Early levels"
"party.fixture.scout" = "Scout class"
"#)
        .with("profile/quests_party.toml", r#"
[party]
max_size=3
[board]
class_lines=[[1,9],[77]]
level_bands=[[1,10],[11,20]]
message_max=16
"#)
        .with("profile/ui/quests_party.toml", board_ids.to_owned() + r#"
[nqp.windows.party.ids]
static_name_0='MEMBER_TOP'
[nqp.party]
name_effect="drop"
class_icons=[{classes=[9],nations=[1],image='tex/fixture-class.ktx2'}]
layers=[{kind=1,suffix='a'},{kind=2,suffix='b'}]
leader_symbol='tex/fixture-leader.ktx2'
[nqp.board]
rows=2
columns=[{content='number',first=0},{content='kind',first=2},{content='name',first=4},{content='message',first=6},{content='classes',first=8},{content='zone',first=10},{content='levels',first=12},{content='members',first=14}]
zones=[{zone=14,text='party.fixture.field'}]
zone_names=[{zone=14,text='party.fixture.field'}]
level_texts=['party.board.all','party.fixture.low']
class_icons=[{group=0,nations=[1],image='tex/fixture-board-class.ktx2'},{group=1,nations=[1],image='tex/fixture-board-class-b.ktx2'}]
off_zones=[16]
"#)
}

fn launch(script: WorldScript) -> (FrontRuntime, FrameLoop, crate::Recording) {
    crate::movement_session_from(script, &fixture_profile(), fixture_tables)
}

fn fixture_tables(content: &mut cs_client::front::roles::FrontContent) {
    package_tables(content);
    add_quest_table(
        content,
        "classes",
        "[[row]]
id=9
nation=1
line=9
name='party.fixture.scout'",
    );
}

/// The fixture's tables but `classes`, which a package gives as a creation table the loader keeps out of
/// `content.tables`.
fn package_tables(content: &mut cs_client::front::roles::FrontContent) {
    add_quest_table(
        content,
        "npc_menus",
        r#"
[[row]]
id = 1
choices = [{ control = "open_board", action = "party_board", label = "party.fixture.open_board" }]
"#,
    );
    add_quest_table(
        content,
        "quests",
        "[[row]]
id=1
title='fixture.title'",
    );
    add_quest_table(content, "statuses", "[[row]]\nid=1\nkey='fixture_layer'\nlayer=1");
}

fn member(id: u64, entity: Option<u32>, name: &str, leader: bool) -> ServerMessage {
    ServerMessage::PartyMember {
        member: Member {
            id,
            entity,
            name: name.into(),
            leader,
            level: 9,
            class: 9,
            race: 1,
            nation: 1,
            hp: 80,
            hp_max: 100,
            mp: 20,
            mp_max: 40,
            zone: FIELD,
            online: true,
        },
    }
}

fn party_info(leader: u64, max_size: u8) -> ServerMessage {
    ServerMessage::PartyInfo {
        party: 8,
        leader,
        loot: PartyLootMode::Taker,
        max_size,
    }
}

fn push(script: WorldScript, action: u16, messages: Vec<ServerMessage>) -> WorldScript {
    script.on_send(
        ClientMessage::Emote { action },
        messages.into_iter().map(|message| (0, message)),
    )
}

fn trigger(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(ClientMessage::Emote { action }).unwrap();
    clock.run(front);
    clock.run(front);
}

fn tap(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, name: NamedKey) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(name),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

fn chat(front: &mut FrontRuntime, clock: &mut FrameLoop, value: &str) {
    if !front.ui.chat_entry_focused {
        tap(front, clock, KeyCode::Enter, NamedKey::Enter);
    }
    tap(front, clock, KeyCode::Backspace, NamedKey::Backspace);
    front.queue_input(InputEvent::Text(TextEvent::Chars(value.into())));
    clock.run(front);
    tap(front, clock, KeyCode::Enter, NamedKey::Enter);
}

fn answer(front: &mut FrontRuntime, clock: &mut FrameLoop, role: &str, answer: BoxAnswer) {
    front.queue_action(ScreenAction::BoxAnswer {
        role: role.into(),
        answer,
        text: None,
    });
    clock.run(front);
    clock.run(front);
}

fn advance(front: &mut FrontRuntime, clock: &mut FrameLoop, frames: usize) {
    for _ in 0..frames {
        clock.run(front);
    }
}

fn m10_requests(recording: &crate::Recording) -> Vec<M10> {
    recording
        .requests()
        .into_iter()
        .filter_map(|entry| match entry.request {
            WorldRequest::M10(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn node<'a>(front: &'a FrontRuntime, window: &str, role: &str) -> &'a cs_ui::tree::UiNode {
    let id = front.ui.windows.named_window(window).unwrap();
    let control = front.hud().unwrap().m10_control(window, role).unwrap();
    front.ui.windows.window(id).unwrap().tree.node(control).unwrap()
}

fn member_label<'a>(front: &'a FrontRuntime, role: &str) -> &'a cs_ui::tree::UiNode {
    let label = *node(front, PARTY, role).children().first().unwrap();
    let window = front.ui.windows.named_window(PARTY).unwrap();
    front.ui.windows.window(window).unwrap().tree.node(label).unwrap()
}

fn member_name(front: &FrontRuntime, role: &str) -> String {
    member_label(front, role).text.clone().unwrap()
}

fn percent(front: &FrontRuntime, role: &str) -> f64 {
    match &node(front, PARTY, role).control {
        ControlState::Progress(progress) => Some(progress.value()),
        _ => None,
    }
    .unwrap()
}

#[test]
fn t_nqp_party_01_07_invitation_roster_target_loot_chat_and_leave() {
    let incoming = |from, name: &str, expires| ServerMessage::PartyInvited {
        from,
        name: name.into(),
        level: 5,
        class: 9,
        expires,
    };
    let script = push(
        WorldScript::new(OWN).at(0, crate::target_spawn(11, EntityKind::Player, 3.0, 3.0, 1, 0)),
        80,
        vec![incoming(72, "Visitor", 60)],
    );
    let script = push(script, 81, vec![incoming(SCOUT, "Scout", 60)])
        .on_send(
            M10::PartyAnswer {
                from: SCOUT,
                accept: true,
                blocked: false,
            },
            [
                (0, party_info(OWN_ID, 3)),
                (0, member(OWN_ID, Some(OWN), "Local", true)),
                (0, member(SCOUT, Some(11), "Scout", false)),
            ],
        )
        .on_send(
            M10::PartyPromote { member: SCOUT },
            [(0, ServerMessage::PartyLeader { member: SCOUT })],
        )
        .on_send(
            M10::PartyLoot {
                mode: PartyLootMode::RoundRobin,
            },
            [(
                0,
                ServerMessage::PartyResult {
                    code: PartyCode::Ok,
                    detail: None,
                },
            )],
        )
        .on_send(
            M10::PartyLeave {},
            [(
                0,
                ServerMessage::PartyRemoved {
                    member: OWN_ID,
                    reason: PartyRemovedReason::Left,
                },
            )],
        );
    let script = push(
        script,
        82,
        vec![
            ServerMessage::PartyVitals {
                vitals: vec![PartyVital {
                    member: SCOUT,
                    hp: 10,
                    hp_max: 100,
                    mp: 0,
                    mp_max: 0,
                }],
            },
            ServerMessage::PartyStatus {
                member: SCOUT,
                kind: 1,
                on: true,
            },
            ServerMessage::PartyStatus {
                member: SCOUT,
                kind: 2,
                on: true,
            },
        ],
    );
    let script = push(
        script,
        86,
        vec![ServerMessage::StatusUpdate {
            full: true,
            set: vec![cs_client::session::skills::StatusEntry {
                instance: 1,
                status: 1,
                skill: None,
                item: None,
                beneficial: false,
                remaining: None,
                total: None,
                cancellable: false,
                form: None,
                extended: false,
            }],
            removed: vec![],
        }],
    );
    let script = push(script, 83, vec![incoming(73, "Expired", 1)]);
    let (mut front, mut clock, recording) = launch(script);
    trigger(&mut front, &mut clock, 80);
    assert!(
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.text.contains("Visitor") && posted.text.contains("Scout class"))
    );
    tap(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(m10_requests(&recording).contains(&M10::PartyAnswer {
        from: 72,
        accept: false,
        blocked: false
    }));
    trigger(&mut front, &mut clock, 83);
    advance(&mut front, &mut clock, 24);
    assert!(
        front
            .state()
            .boxes
            .iter()
            .all(|posted| posted.role != "party.invited")
    );
    assert!(
        !m10_requests(&recording)
            .iter()
            .any(|request| matches!(request, M10::PartyAnswer { from: 73, .. }))
    );
    trigger(&mut front, &mut clock, 81);
    tap(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    advance(&mut front, &mut clock, 40);
    assert!(visible(&front, PARTY));
    assert_eq!(member_name(&front, "static_name_0"), "Local");
    assert_eq!(member_name(&front, "static_name_1"), "Scout");
    assert_eq!(percent(&front, "progress_hp_1"), 80.0);
    assert_eq!(percent(&front, "progress_mp_1"), 50.0);
    assert!(node(&front, PARTY, "static_name_1").tooltip.is_some());
    assert!(matches!(&member_label(&front, "static_name_1").control,
        cs_ui::controls::ControlState::Text(state)
        if state.effect_offsets == Some(&[[1.0, 1.0], [2.0, 2.0]])));

    trigger(&mut front, &mut clock, 82);
    assert!((75.0..80.0).contains(&percent(&front, "progress_hp_1")));
    assert!(node(&front, PARTY, "progress_hp_1").hidden);
    let layer_a = node(&front, PARTY, "progress_hp_1_a").hidden;
    advance(&mut front, &mut clock, 20);
    assert_ne!(node(&front, PARTY, "progress_hp_1_a").hidden, layer_a);
    assert_eq!(percent(&front, "progress_mp_1"), 50.0);
    trigger(&mut front, &mut clock, 86);
    assert!(node(&front, PARTY, "progress_hp_0").hidden);
    assert!(!node(&front, PARTY, "progress_hp_0_a").hidden);
    ui_click(&mut front, &mut clock, PARTY, "area_1");
    assert_eq!(
        front.world_target(),
        Some(cs_client::world::pick::Selection::Entity(11))
    );
    ui_click(&mut front, &mut clock, PARTY, "btn_down_1");
    assert_eq!(member_name(&front, "static_name_0"), "Scout");
    let mut draw = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut draw);
    assert!(draw.quads.iter().any(|quad| quad.colour == 0xff00ff00));
    assert!(
        draw.quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some("tex/fixture-class.ktx2"))
    );
    chat(&mut front, &mut clock, "%ready");
    assert!(recording.messages().iter().any(|entry| matches!(&entry.message, ClientMessage::ChatSend { channel: ChatChannel::Party, text, .. } if text == "ready")));
    chat(&mut front, &mut clock, "/loot round_robin");
    chat(&mut front, &mut clock, "/promote");
    assert!(m10_requests(&recording).contains(&M10::PartyLoot {
        mode: PartyLootMode::RoundRobin
    }));
    assert!(m10_requests(&recording).contains(&M10::PartyPromote { member: SCOUT }));
    chat(&mut front, &mut clock, "/leaveparty");
    advance(&mut front, &mut clock, 2);
    assert!(!visible(&front, PARTY));
    assert!(m10_requests(&recording).contains(&M10::PartyLeave {}));
    chat(&mut front, &mut clock, "%gone");
    assert!(
        !recording
            .messages()
            .iter()
            .any(|entry| matches!(&entry.message, ClientMessage::ChatSend { text, .. } if text == "gone"))
    );
}

fn entry(owner: u64, name: &str, kind: BoardKind) -> BoardEntry {
    BoardEntry {
        owner,
        name: name.into(),
        kind,
        level: 7,
        class: 9,
        wanted: 1,
        zone: FIELD,
        members: if kind == BoardKind::Party { 2 } else { 0 },
        nation: 1,
        message: "Field work".into(),
    }
}

fn listing(page: u16, pages: u16, entries: Vec<BoardEntry>) -> ServerMessage {
    ServerMessage::BoardList { page, pages, entries }
}

fn list_query(page: u16, kind: BoardQueryKind, zone: Option<u16>, level_band: u8) -> M10 {
    M10::BoardQuery {
        page,
        kind,
        zone,
        level_band,
    }
}

#[test]
fn t_isv_060_party_board_choice_opens_the_board_without_a_menu_request() {
    let query = list_query(0, BoardQueryKind::All, None, 0);
    let script = push(
        WorldScript::new(OWN),
        89,
        vec![ServerMessage::NpcMenu {
            npc: 55,
            menu: 1,
            mall_shown: None,
        }],
    )
    .on_send(
        query.clone(),
        [(0, listing(0, 1, vec![entry(SCOUT, "Scout", BoardKind::Seeker)]))],
    )
    .on_send(
        query.clone(),
        [(4, listing(0, 1, vec![entry(72, "Courier", BoardKind::Seeker)]))],
    );
    let (mut front, mut clock, recording) = launch(script);

    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(m10_requests(&recording).as_slice(), std::slice::from_ref(&query));
    assert_eq!(text_control(&front, BOARD, "text_04"), "Scout");
    ui_click(&mut front, &mut clock, BOARD, "btn_close");
    assert!(!visible(&front, BOARD));

    trigger(&mut front, &mut clock, 89);
    assert!(visible(&front, NPC_MENU));
    let menu = front.ui.windows.named_window(NPC_MENU).unwrap();
    let tree = &front.ui.windows.window(menu).unwrap().tree;
    let [l, t, r, b] = tree.node(tree.find([OPEN_BOARD]).unwrap()).unwrap().rect;
    let position = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    front.queue_input(InputEvent::CursorMoved(position));
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(&mut front);
    }
    assert!(!visible(&front, NPC_MENU));
    assert!(!visible(&front, BOARD));
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(text_control(&front, BOARD, "text_04"), "Courier");
    assert_eq!(m10_requests(&recording), [query.clone(), query]);
    assert!(
        recording
            .messages()
            .iter()
            .all(|entry| !matches!(entry.message, ClientMessage::NpcMenuChoice { .. }))
    );
}

fn pick_list(front: &mut FrontRuntime, clock: &mut FrameLoop, role: &str, row: usize) {
    use cs_ui::text::TextMetrics;
    let list = node(front, BOARD, role);
    assert!(!list.hidden, "dropdown {role} is closed");
    let [l, t, _, _] = list.rect;
    let (font, spacing) = match (&list.kind, &list.control) {
        (cs_formats::layout::NodeKind::List { font, .. }, ControlState::List(state)) => {
            assert!(row < state.rows().len(), "{role} has rows {:?}", state.rows());
            Some((font.clone(), state.spacing))
        }
        _ => None,
    }
    .unwrap();
    let scale = front.ui.windows.scale();
    let cell = front
        .controls
        .text_metrics()
        .measure(&font, scale.factor() as f32, "")
        .line_height
        .round() as i32;
    assert!(cell > 0, "list needs a measurable font");
    let advance = (cell + scale.pixels(spacing)).max(1);
    let position = CursorPosition {
        x: f64::from(l + 4),
        y: f64::from(t + advance * row as i32 + cell / 2),
    };
    front.queue_input(InputEvent::CursorMoved(position));
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button: cs_platform::input::MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
}

#[test]
fn t_hud_118_board_registers_only_an_unlisted_solo_seeker() {
    use cs_client::session::messages::state_bits;
    use cs_profile::ProfileSource;
    let mut source = fixture_profile();
    let path = "profile/ui/quests_party.toml";
    let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(
        path,
        values.replace(
            "[nqp.board]",
            "[nqp.board]
seek_message='party.fixture.open_board'",
        ),
    );
    for (state, expected) in [
        (
            0,
            M10::BoardRegister {
                kind: BoardKind::Seeker,
                wanted: 0,
                message: "Open party board".into(),
            },
        ),
        (
            state_bits::RECRUIT_SEEKING,
            list_query(0, BoardQueryKind::All, None, 0),
        ),
        (state_bits::IN_PARTY, list_query(0, BoardQueryKind::All, None, 0)),
    ] {
        let script = WorldScript::new(OWN).at(
            0,
            ServerMessage::EntityState {
                id: OWN,
                hp_pct: 100,
                state,
            },
        );
        let (mut front, mut clock, recording) = crate::movement_session_from(script, &source, fixture_tables);
        chat(&mut front, &mut clock, "/recruit");
        assert_eq!(m10_requests(&recording), [expected]);
    }
}

#[test]
fn t_nqp_08_board_pages_filters_named_invite_and_auto() {
    let seeker = entry(SCOUT, "Outside View", BoardKind::Seeker);
    // The party wants both class groups; the seeker (class 9) fits group 0 only.
    let party = BoardEntry {
        wanted: 0b11,
        ..entry(72, "Ready Party", BoardKind::Party)
    };
    let any = list_query(0, BoardQueryKind::All, None, 0);
    let filtered = list_query(0, BoardQueryKind::All, None, 1);
    let next = list_query(1, BoardQueryKind::All, None, 1);
    let script = WorldScript::new(OWN)
        .on_send(
            any.clone(),
            [(0, listing(0, 2, vec![seeker.clone(), party.clone()]))],
        )
        .on_send(
            filtered.clone(),
            [(0, listing(0, 2, vec![seeker, party.clone()]))],
        )
        .on_send(next.clone(), [(0, listing(1, 2, vec![party]))])
        .on_send(filtered.clone(), [(0, listing(0, 1, vec![]))]);
    let (mut front, mut clock, recording) = launch(script);
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(text_control(&front, BOARD, "text_04"), "Outside View");
    assert_eq!(text_control(&front, BOARD, "text_14"), "-");
    assert_eq!(text_control(&front, BOARD, "text_15"), "2/3");
    assert_eq!(text_control(&front, BOARD, "text_10"), "Field");
    assert_eq!(text_control(&front, BOARD, "string_page"), "1");
    let mut draw = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut draw);
    assert_eq!(
        draw.quads
            .iter()
            .filter(|quad| quad.texture.asset_id() == Some("tex/fixture-board-class.ktx2"))
            .count(),
        2
    );
    // NQP-071 icon geometry: squares of the cell text's height - 6 px, the first 2 px right and 1 px down from
    // the cell's corner, group i at i icon widths. Row 0 is the seeker (cell text_08), row 1 the party (text_09).
    let icons: Vec<_> = draw
        .quads
        .iter()
        .filter_map(|quad| match quad.texture.asset_id() {
            Some("tex/fixture-board-class.ktx2") => Some((0, quad.rect)),
            Some("tex/fixture-board-class-b.ktx2") => Some((1, quad.rect)),
            _ => None,
        })
        .collect();
    let expected = |cell: &str, group: u8| {
        let [left, top, _, bottom] = node(&front, BOARD, cell).rect.map(|edge| edge as f32);
        let size = bottom - top - 6.0;
        let x = left + 2.0 + f32::from(group) * size;
        (group, [x, top + 1.0, x + size, top + 1.0 + size])
    };
    assert_eq!(
        icons,
        [
            expected("text_08", 0),
            expected("text_09", 0),
            expected("text_09", 1)
        ]
    );
    ui_click(&mut front, &mut clock, BOARD, "btn_invite");
    assert!(m10_requests(&recording).contains(&M10::PartyInvite {
        name: "Outside View".into()
    }));
    ui_click(&mut front, &mut clock, BOARD, "btn_level");
    pick_list(&mut front, &mut clock, "list_level", 1);
    assert_eq!(text_control(&front, BOARD, "text_level"), "Early levels");
    let before = m10_requests(&recording).len();
    ui_click(&mut front, &mut clock, BOARD, "btn_page_down");
    assert_eq!(m10_requests(&recording).len(), before);
    ui_click(&mut front, &mut clock, BOARD, "btn_refresh");
    ui_click(&mut front, &mut clock, BOARD, "btn_page_up");
    advance(&mut front, &mut clock, 2);
    assert_eq!(text_control(&front, BOARD, "string_page"), "2");
    assert_eq!(text_control(&front, BOARD, "text_00"), "3");
    let before = m10_requests(&recording).len();
    ui_click(&mut front, &mut clock, BOARD, "btn_page_up");
    assert_eq!(m10_requests(&recording).len(), before);
    let ask = M10::BoardJoinAsk {
        leader: "Ready Party".into(),
    };
    ui_click(&mut front, &mut clock, BOARD, "btn_auto");
    assert_eq!(m10_requests(&recording).last(), Some(&ask));
    advance(&mut front, &mut clock, 103);
    assert_eq!(
        m10_requests(&recording)
            .iter()
            .filter(|request| **request == ask)
            .count(),
        2
    );
    ui_click(&mut front, &mut clock, BOARD, "btn_refresh");
    advance(&mut front, &mut clock, 2);
    assert_eq!(text_control(&front, BOARD, "text_04"), "");
    assert!(node(&front, BOARD, "btn_invite").disabled);
    assert!(node(&front, BOARD, "btn_whisper").disabled);
    assert!(node(&front, BOARD, "btn_edit").disabled);
    advance(&mut front, &mut clock, 105);
    let requests = m10_requests(&recording);
    assert_eq!(requests.iter().filter(|request| **request == ask).count(), 2);
    assert_eq!(requests.iter().filter(|request| **request == filtered).count(), 2);
    assert!(requests.contains(&any) && requests.contains(&next));
}

/// NQS-080 (#233): the fixture with a third class group listing only the line 103, each group with an icon
/// `tex/fixture-line-<group>.ktx2`, and a `classes` table where class 110 is of line 103, class 1 of its own line
/// and class 120 of line 200, which no group lists (103 and 200 are rows of their own lines).
fn class_line_source() -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;
    let mut source = fixture_profile();
    let mut edit = |path: &str, from: &str, to: &str| {
        let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        assert!(values.contains(from), "{path}: {from}");
        source.insert(path, values.replace(from, to));
    };
    edit(
        "profile/quests_party.toml",
        "class_lines=[[1,9],[77]]",
        "class_lines=[[1,9],[77],[103]]",
    );
    let icons = (0..3)
        .map(|group| format!("{{group={group},nations=[1],image='tex/fixture-line-{group}.ktx2'}}"))
        .collect::<Vec<_>>()
        .join(",");
    edit(
        "profile/ui/quests_party.toml",
        "class_icons=[{group=0,nations=[1],image='tex/fixture-board-class.ktx2'},{group=1,nations=[1],image='tex/fixture-board-class-b.ktx2'}]",
        &format!("class_icons=[{icons}]"),
    );
    source
}

/// The `classes` rows of [`class_line_source`]: class 110 is of line 103, class 1 of its own line and class 120 of
/// line 200.
fn class_line_rows() -> String {
    [(9, 9), (1, 1), (103, 103), (110, 103), (200, 200), (120, 200)]
        .iter()
        .map(|(id, line)| format!("[[row]]\nid={id}\nnation=1\nline={line}\nname='party.fixture.scout'\n"))
        .collect()
}

fn class_line_tables(content: &mut cs_client::front::roles::FrontContent) {
    fixture_tables(content);
    add_quest_table(content, "classes", &class_line_rows());
}

/// [`class_line_source`] with its `classes` table compiled into the package (#241), as a release gives it: the
/// loader keeps it with the profile's creation tables, out of `content.tables`. Use with [`package_tables`].
fn class_line_package() -> cs_profile::MemorySource {
    let mut source = class_line_source();
    super::add_package_table(&mut source, "classes", &class_line_rows());
    source
}

/// The seeker icons drawn on the board's first row (cell `text_08`), the `tex/fixture-line-<group>.ktx2` ones.
fn first_row_line_icons(front: &mut FrontRuntime) -> Vec<String> {
    // Row 0's icons sit 1 px below the cell's top.
    let top = node(front, BOARD, "text_08").rect[1] as f32 + 1.0;
    let mut draw = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads
        .iter()
        .filter_map(|quad| {
            let asset = quad.texture.asset_id()?;
            (asset.starts_with("tex/fixture-line-") && (quad.rect[1] - top).abs() < 0.5)
                .then(|| asset.to_owned())
        })
        .collect()
}

/// NQS-080 (#233): a character fits a group of `board.class_lines` that lists its class or its class's `line`. A
/// seeker of class 110 (line 103) gets the icon of the group listing 103, and a player of that class asks a party
/// wanting that group to join; class 1, listed itself, still fits its group; class 120, whose line no group lists,
/// gets no icon and fits no party, even one wanting every group.
#[test]
fn nqs_080_a_class_fits_the_board_group_that_lists_its_line() {
    let source = class_line_source();
    for (class, group) in [(110u16, Some(2u32)), (1, Some(0)), (120, None)] {
        let seeker = BoardEntry {
            class,
            wanted: 0,
            ..entry(SCOUT, "Outside View", BoardKind::Seeker)
        };
        let party = BoardEntry {
            wanted: group.map_or(0b111, |group| 1 << group),
            ..entry(72, "Ready Party", BoardKind::Party)
        };
        let script = WorldScript::new(OWN).on_send(
            list_query(0, BoardQueryKind::All, None, 0),
            [(0, listing(0, 1, vec![seeker, party]))],
        );
        let character = crate::CHARACTERS.replace("class = 1\n", &format!("class = {class}\n"));
        let port = crate::StubConfig::parse(crate::fixture::stub(&character, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let (mut front, mut clock, recording) =
            crate::movement_session_with_port(port, &source, "0.05", class_line_tables);
        assert_eq!(front.world_player().unwrap().character.summary.class, class);
        chat(&mut front, &mut clock, "/recruit");
        crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
        // Row 0 is the seeker (cell text_08); its icons sit 1 px below the cell's top.
        let top = node(&front, BOARD, "text_08").rect[1] as f32 + 1.0;
        let mut draw = cs_ui::draw::UiDrawList::default();
        front.draw_ui(&mut draw);
        let seeker_icons: Vec<String> = draw
            .quads
            .iter()
            .filter_map(|quad| {
                let asset = quad.texture.asset_id()?;
                (asset.starts_with("tex/fixture-line-") && (quad.rect[1] - top).abs() < 0.5)
                    .then(|| asset.to_owned())
            })
            .collect();
        let expected: Vec<String> = group
            .map(|group| format!("tex/fixture-line-{group}.ktx2"))
            .into_iter()
            .collect();
        assert_eq!(seeker_icons, expected, "class {class}");
        ui_click(&mut front, &mut clock, BOARD, "btn_auto");
        let ask = M10::BoardJoinAsk {
            leader: "Ready Party".into(),
        };
        assert_eq!(
            m10_requests(&recording).contains(&ask),
            group.is_some(),
            "class {class}"
        );
    }
}

/// NQS-080 (#241): with `classes` from the package, which the loader keeps out of `content.tables`, a seeker of class
/// 110 (line 103) still gets the icon of the group listing 103.
#[test]
fn nqs_080_a_packaged_classes_table_gives_class_110_the_icon_of_its_lines_group() {
    let seeker = BoardEntry {
        class: 110,
        wanted: 0,
        ..entry(SCOUT, "Outside View", BoardKind::Seeker)
    };
    let script = WorldScript::new(OWN).on_send(
        list_query(0, BoardQueryKind::All, None, 0),
        [(0, listing(0, 1, vec![seeker]))],
    );
    let (mut front, mut clock, _) =
        crate::movement_session_from(script, &class_line_package(), package_tables);
    // The loader keeps the package's `classes` with the profile's creation tables, not in `content.tables`.
    assert!(!front.content.tables.contains_key("classes"));
    let creation = &front.content.profile.front_data().creation;
    assert!(
        creation
            .table("classes")
            .is_some_and(|classes| classes.get(110u32).is_some())
    );
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(first_row_line_icons(&mut front), ["tex/fixture-line-2.ktx2"]);
}

/// NQP-065, NQP-091 (#241): the invitation's `{class}` is the class's name from the package's `classes` table, which
/// the loader keeps out of `content.tables`.
#[test]
fn nqp_065_the_invitation_names_the_class_from_a_packaged_classes_table() {
    let script = push(
        WorldScript::new(OWN),
        80,
        vec![ServerMessage::PartyInvited {
            from: 72,
            name: "Visitor".into(),
            level: 61,
            class: 110,
            expires: 60,
        }],
    );
    let (mut front, mut clock, _) =
        crate::movement_session_from(script, &class_line_package(), package_tables);
    assert!(!front.content.tables.contains_key("classes"));
    trigger(&mut front, &mut clock, 80);
    let question = front
        .state()
        .boxes
        .iter()
        .find(|posted| posted.text.contains("Visitor"))
        .map(|posted| posted.text.clone());
    assert!(
        question
            .as_deref()
            .is_some_and(|text| text.contains("(level 61, Scout class)")),
        "{question:?}"
    );
}

/// The fixture with four class groups, each with an icon `tex/fixture-icon-<group>.ktx2`, the `classes` cell of
/// the first row (`text_08`) `height` px high and `nqp.board.class_icon_trim` set to `trim` (unset: the default).
fn class_icon_source(trim: Option<u8>, height: i32) -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;
    let mut source = fixture_profile();
    let mut edit = |path: &str, from: &str, to: &str| {
        let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
        assert!(values.contains(from), "{path}: {from}");
        source.insert(path, values.replace(from, to));
    };
    edit(
        "ui/m10/party_board.cslayout",
        "rect=[192, 35, 239, 63]",
        &format!("rect=[192, 35, 239, {}]", 35 + height),
    );
    edit(
        "profile/quests_party.toml",
        "class_lines=[[1,9],[77]]",
        "class_lines=[[1,9],[77],[78],[79]]",
    );
    let icons = (0..4)
        .map(|group| format!("{{group={group},nations=[1],image='tex/fixture-icon-{group}.ktx2'}}"))
        .collect::<Vec<_>>()
        .join(",");
    let trim = trim.map_or_else(String::new, |trim| format!("class_icon_trim={trim}\n"));
    edit(
        "profile/ui/quests_party.toml",
        "class_icons=[{group=0,nations=[1],image='tex/fixture-board-class.ktx2'},{group=1,nations=[1],image='tex/fixture-board-class-b.ktx2'}]",
        &format!("{trim}class_icons=[{icons}]"),
    );
    source
}

/// NQP-071 (Q-2496): a class icon is a square of the row's height less `nqp.board.class_icon_trim` (default 6, the
/// size before the key), the first 2 px right and 1 px down from the cell's corner and group i at i icon widths: 22 px
/// icons in a 28 px row by default, and with 10 in a 26 px row 16 px icons at x offsets 0, 16, 32 and 48.
#[test]
fn t_nqp_071_q2496_class_icon_size_is_the_row_height_less_the_trim() {
    for (trim, height, size, offsets) in [
        (None, 28, 22.0, [0.0, 22.0, 44.0, 66.0]),
        (Some(10), 26, 16.0, [0.0, 16.0, 32.0, 48.0]),
    ] {
        let party = BoardEntry {
            wanted: 0b1111,
            ..entry(72, "Ready Party", BoardKind::Party)
        };
        let script = WorldScript::new(OWN).on_send(
            list_query(0, BoardQueryKind::All, None, 0),
            [(0, listing(0, 1, vec![party]))],
        );
        let source = class_icon_source(trim, height);
        let (mut front, mut clock, _) = crate::movement_session_from(script, &source, fixture_tables);
        chat(&mut front, &mut clock, "/recruit");
        crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
        let [left, top, _, bottom] = node(&front, BOARD, "text_08").rect.map(|edge| edge as f32);
        assert_eq!(bottom - top, height as f32);
        let mut draw = cs_ui::draw::UiDrawList::default();
        front.draw_ui(&mut draw);
        let mut icons: Vec<(String, [f32; 4])> = draw
            .quads
            .iter()
            .filter_map(|quad| {
                let asset = quad.texture.asset_id()?;
                asset
                    .starts_with("tex/fixture-icon-")
                    .then(|| (asset.to_owned(), quad.rect))
            })
            .collect();
        icons.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        let expected: Vec<_> = offsets
            .iter()
            .enumerate()
            .map(|(group, offset)| {
                let x = left + 2.0 + offset;
                (
                    format!("tex/fixture-icon-{group}.ktx2"),
                    [x, top + 1.0, x + size, top + 1.0 + size],
                )
            })
            .collect();
        assert_eq!(icons, expected, "trim {trim:?}, row {height} px");
    }
}

// NQP-072: the list that shows the board centres it in the viewport at the UI scale; a board already shown and
// moved keeps its place on a page turn; closing and reopening centres it again.
#[test]
fn t_nqp_072_board_list_centres_the_shown_board_and_a_page_turn_keeps_it_in_place() {
    let first = list_query(0, BoardQueryKind::All, None, 0);
    let next = list_query(1, BoardQueryKind::All, None, 0);
    let script = WorldScript::new(OWN)
        .on_send(
            first.clone(),
            [(0, listing(0, 2, vec![entry(SCOUT, "Scout", BoardKind::Seeker)]))],
        )
        .on_send(
            next.clone(),
            [(0, listing(1, 2, vec![entry(72, "Courier", BoardKind::Seeker)]))],
        )
        .on_send(
            first,
            [(0, listing(0, 2, vec![entry(SCOUT, "Scout", BoardKind::Seeker)]))],
        );
    let (mut front, mut clock, recording) = launch(script);
    front.resize_ui([1920, 1080], cs_ui::placement::UiScale::resolve(Some(1.5), 1.0));
    let rect = |front: &FrontRuntime| {
        let id = front.ui.windows.named_window(BOARD).unwrap();
        front.ui.windows.window(id).unwrap().rect()
    };
    // The 400 × 300 layout root at (100, 100) is 600 × 450 at scale 1.5, centred in 1920 × 1080.
    let centred = [660, 315, 1260, 765];

    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(rect(&front), centred);
    let board = front.ui.windows.named_window(BOARD).unwrap();
    assert_eq!(front.ui.windows.focused(), Some(board));

    front.ui.windows.move_to(board, [40, 30]);
    ui_click(&mut front, &mut clock, BOARD, "btn_page_up");
    advance(&mut front, &mut clock, 2);
    assert_eq!(m10_requests(&recording).last(), Some(&next));
    assert_eq!(text_control(&front, BOARD, "string_page"), "2");
    assert_eq!(text_control(&front, BOARD, "text_04"), "Courier");
    assert_eq!(rect(&front), [40, 30, 640, 480]);

    ui_click(&mut front, &mut clock, BOARD, "btn_close");
    assert!(!visible(&front, BOARD));
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(text_control(&front, BOARD, "text_04"), "Scout");
    assert_eq!(rect(&front), centred);
}

/// Whether the board node at `path` (IDs from the window root) is visible with all its ancestors.
fn board_path_visible(front: &FrontRuntime, path: &[&str]) -> bool {
    let id = front.ui.windows.named_window(BOARD).unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    tree.is_visible(tree.find(path.iter().copied()).unwrap())
}

/// The visibility of the kind and zone filter groups (each with its backing image and list) and of the level
/// list directly under the root, in that order, and the number of backing image quads drawn.
fn filter_state(front: &mut FrontRuntime) -> ([bool; 3], usize) {
    for (name, list) in [("kind", "list_filter_kind"), ("zone", "list_zone")] {
        let group = format!("group_filter_{name}");
        let image = format!("image_filter_{name}");
        let shown = board_path_visible(front, &[&group]);
        assert_eq!(
            board_path_visible(front, &[&group, list]),
            shown,
            "{list} follows {group}"
        );
        assert_eq!(
            board_path_visible(front, &[&group, &image]),
            shown,
            "{image} follows {group}"
        );
    }
    let mut draw = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut draw);
    let backs = draw
        .quads
        .iter()
        .filter(|quad| quad.texture.asset_id() == Some("tex/fixture-board-back.ktx2"))
        .count();
    (
        [
            board_path_visible(front, &["group_filter_kind"]),
            board_path_visible(front, &["group_filter_zone"]),
            board_path_visible(front, &["list_level"]),
        ],
        backs,
    )
}

fn grouped_launch() -> (FrontRuntime, FrameLoop, crate::Recording) {
    let query = list_query(0, BoardQueryKind::All, None, 0);
    let script = WorldScript::new(OWN).on_send(
        query,
        [(0, listing(0, 1, vec![entry(SCOUT, "Scout", BoardKind::Seeker)]))],
    );
    let (mut front, mut clock, recording) =
        crate::movement_session_from(script, &fixture_profile_with(&["kind", "zone"]), fixture_tables);
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    (front, clock, recording)
}

// NQP-070 (Q-1834): a filter list in a group of its own shows and hides with the group and its backing image:
// the board opens with every group hidden, a button shows its group and hides the others, the same button again
// hides it, and picking an entry hides its group.
#[test]
fn t_nqp_070_filter_groups_show_and_hide_with_their_lists() {
    let (mut front, mut clock, _recording) = grouped_launch();
    assert_eq!(filter_state(&mut front), ([false; 3], 0));

    ui_click(&mut front, &mut clock, BOARD, "btn_kind");
    assert_eq!(filter_state(&mut front), ([true, false, false], 1));
    ui_click(&mut front, &mut clock, BOARD, "btn_zone");
    assert_eq!(filter_state(&mut front), ([false, true, false], 1));
    ui_click(&mut front, &mut clock, BOARD, "btn_zone");
    assert_eq!(filter_state(&mut front), ([false; 3], 0));

    ui_click(&mut front, &mut clock, BOARD, "btn_kind");
    assert_eq!(filter_state(&mut front), ([true, false, false], 1));
    pick_list(&mut front, &mut clock, "list_kind", 1);
    assert_eq!(text_control(&front, BOARD, "text_kind"), "Seekers");
    assert_eq!(filter_state(&mut front), ([false; 3], 0));
    assert!(board_path_visible(&front, &[]), "the board root stays shown");
}

// NQP-070: a filter list directly under the window root shows and hides alone, as before, next to grouped lists:
// its button shows it and hides an open group, the same button again hides it, and picking an entry hides it,
// while the board root stays shown throughout.
#[test]
fn t_nqp_070_a_filter_list_under_the_root_shows_and_hides_alone() {
    let (mut front, mut clock, _recording) = grouped_launch();
    assert!(board_path_visible(&front, &[]), "the board root is shown");
    ui_click(&mut front, &mut clock, BOARD, "btn_kind");
    assert_eq!(filter_state(&mut front), ([true, false, false], 1));
    ui_click(&mut front, &mut clock, BOARD, "btn_level");
    assert_eq!(filter_state(&mut front), ([false, false, true], 0));
    assert!(board_path_visible(&front, &[]), "the board root stays shown");
    ui_click(&mut front, &mut clock, BOARD, "btn_level");
    assert_eq!(filter_state(&mut front), ([false; 3], 0));
    assert!(board_path_visible(&front, &[]), "the board root stays shown");

    ui_click(&mut front, &mut clock, BOARD, "btn_level");
    pick_list(&mut front, &mut clock, "list_level", 1);
    assert_eq!(text_control(&front, BOARD, "text_level"), "Early levels");
    assert_eq!(filter_state(&mut front), ([false; 3], 0));
    assert!(board_path_visible(&front, &[]), "the board root stays shown");
}

// T-NQP-08 (NQP-070 to NQP-075): each filter button opens its own list; the kind and zone filters are sent by
// Search; the kind, message and levels columns; Auto Entry asks again only once 5 s have passed and stops on a
// second press and when the board closes.
#[test]
fn t_nqp_08_kind_and_zone_filters_columns_and_auto_entry_interval_and_stops() {
    let mut seeker = entry(SCOUT, "Outside View", BoardKind::Seeker);
    seeker.message = "Seeking work".into();
    let party = entry(72, "Ready Party", BoardKind::Party);
    let rows = listing(0, 1, vec![seeker, party]);
    let any = list_query(0, BoardQueryKind::All, None, 0);
    let parties_here = list_query(0, BoardQueryKind::Parties, Some(FIELD), 0);
    let script = WorldScript::new(OWN)
        .on_send(any.clone(), [(0, rows.clone())])
        .on_send(parties_here.clone(), [(0, rows.clone())])
        .on_send(any.clone(), [(0, rows)]);
    // Joining a party (as a member of the asked party's leader) stops Auto Entry.
    let script = push(
        script,
        90,
        vec![
            party_info(72, 3),
            member(72, Some(12), "Ready Party", true),
            member(OWN_ID, Some(OWN), "Local", false),
        ],
    );
    let (mut front, mut clock, recording) = launch(script);
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    assert_eq!(m10_requests(&recording), [any]);

    // Columns: kind (2, 3), message (6, 7) and levels (12, 13) of the seeker and the party row.
    for (control, expected) in [
        ("text_02", "Seekers"),
        ("text_03", "Parties"),
        ("text_06", "Seeking work"),
        ("text_07", "Field work"),
        // Without a level-band rule a row's band runs from 1 to the level maximum.
        ("text_12", "1–65535"),
        ("text_13", "1–65535"),
    ] {
        assert_eq!(text_control(&front, BOARD, control), expected, "{control}");
    }

    // Each filter button shows its own list and hides the others.
    let lists = |front: &FrontRuntime| {
        ["list_kind", "list_zone", "list_level"].map(|role| !node(front, BOARD, role).hidden)
    };
    assert_eq!(lists(&front), [false; 3]);
    ui_click(&mut front, &mut clock, BOARD, "btn_kind");
    assert_eq!(lists(&front), [true, false, false]);
    ui_click(&mut front, &mut clock, BOARD, "btn_zone");
    assert_eq!(lists(&front), [false, true, false]);
    ui_click(&mut front, &mut clock, BOARD, "btn_kind");
    assert_eq!(lists(&front), [true, false, false]);
    pick_list(&mut front, &mut clock, "list_kind", 2);
    assert_eq!(lists(&front), [false; 3]);
    assert_eq!(text_control(&front, BOARD, "text_kind"), "Parties");
    ui_click(&mut front, &mut clock, BOARD, "btn_zone");
    pick_list(&mut front, &mut clock, "list_zone", 1);
    assert_eq!(text_control(&front, BOARD, "text_zone"), "Field");
    assert_eq!(
        m10_requests(&recording).len(),
        1,
        "choosing a filter sends nothing"
    );
    ui_click(&mut front, &mut clock, BOARD, "btn_search");
    advance(&mut front, &mut clock, 2);
    assert_eq!(m10_requests(&recording).last(), Some(&parties_here));

    let ask = M10::BoardJoinAsk {
        leader: "Ready Party".into(),
    };
    let asks = |recording: &crate::Recording| {
        m10_requests(recording)
            .iter()
            .filter(|request| **request == ask)
            .count()
    };
    // Every 5 s: not before (4.85 s after the press), then once after.
    ui_click(&mut front, &mut clock, BOARD, "btn_auto");
    assert_eq!(asks(&recording), 1);
    advance(&mut front, &mut clock, 97);
    assert_eq!(asks(&recording), 1, "Auto Entry asked again before 5 s");
    advance(&mut front, &mut clock, 6);
    assert_eq!(asks(&recording), 2);
    // A second press stops it.
    ui_click(&mut front, &mut clock, BOARD, "btn_auto");
    advance(&mut front, &mut clock, 110);
    assert_eq!(asks(&recording), 2, "a second press did not stop Auto Entry");
    // Closing the board stops it.
    ui_click(&mut front, &mut clock, BOARD, "btn_auto");
    assert_eq!(asks(&recording), 3);
    ui_click(&mut front, &mut clock, BOARD, "btn_close");
    assert!(!visible(&front, BOARD));
    advance(&mut front, &mut clock, 110);
    assert_eq!(asks(&recording), 3, "closing the board did not stop Auto Entry");
    // Joining a party stops it while the board stays shown.
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    ui_click(&mut front, &mut clock, BOARD, "btn_auto");
    assert_eq!(asks(&recording), 4);
    trigger(&mut front, &mut clock, 90);
    assert!(visible(&front, BOARD));
    advance(&mut front, &mut clock, 110);
    assert_eq!(asks(&recording), 4, "joining a party did not stop Auto Entry");
    // Stopped, not merely refused: no further asks are attempted.
    assert!(
        !front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "You already belong to a party."),
        "Auto Entry kept asking after the player joined a party"
    );
}

fn set_entry(front: &mut FrontRuntime, window: &str, value: &str) {
    let id = front.ui.windows.named_window(window).unwrap();
    let edit = front.hud().unwrap().m10_control(window, "edit_message").unwrap();
    front
        .ui
        .windows
        .window_mut(id)
        .unwrap()
        .tree
        .node_mut(edit)
        .unwrap()
        .text = Some(value.into());
}

#[test]
fn t_nqp_08_registration_withdrawal_and_join_request_identity() {
    let seeker = entry(OWN_ID, "Local", BoardKind::Seeker);
    let decision = |action| ServerMessage::BoardResult {
        action,
        kind: BoardKind::Seeker,
        code: PartyCode::Ok,
    };
    let query = list_query(0, BoardQueryKind::All, None, 0);
    let register = M10::BoardRegister {
        kind: BoardKind::Seeker,
        wanted: 0,
        message: "Ready".into(),
    };
    let script = WorldScript::new(OWN)
        .on_send(query.clone(), [(0, listing(0, 1, vec![]))])
        .on_send(register.clone(), [(0, decision(BoardAction::Register))])
        .on_send(query.clone(), [(0, listing(0, 1, vec![seeker]))])
        .on_send(M10::BoardRemove {}, [(0, decision(BoardAction::Remove))])
        .on_send(query, [(0, listing(0, 1, vec![]))]);
    let asked = |from, name: &str, level| ServerMessage::BoardJoinAsked {
        from,
        name: name.into(),
        level,
        class: 9,
    };
    let script = push(
        script,
        87,
        vec![
            party_info(OWN_ID, 2),
            member(OWN_ID, Some(OWN), "Local", true),
            asked(74, "Courier", 6),
            asked(74, "Courier", 8),
            asked(75, "Navigator", 10),
        ],
    );
    let script = push(
        script,
        88,
        vec![member(SCOUT, Some(11), "Scout", false), asked(76, "Late", 12)],
    );
    let (mut front, mut clock, recording) = launch(script);
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    ui_click(&mut front, &mut clock, BOARD, "btn_register");
    let dialog = "board_seeker_dialog";
    assert!(visible(&front, dialog));
    set_entry(&mut front, dialog, "ééééééééé");
    ui_click(&mut front, &mut clock, dialog, "btn_ok");
    assert!(
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.role == "party.board.too_long")
    );
    answer(&mut front, &mut clock, "party.board.too_long", BoxAnswer::Ok);
    assert_eq!(text_control(&front, dialog, "edit_message"), "ééééééééé");
    set_entry(&mut front, dialog, "Ready");
    ui_click(&mut front, &mut clock, dialog, "btn_ok");
    advance(&mut front, &mut clock, 3);
    assert!(m10_requests(&recording).contains(&register));
    ui_click(&mut front, &mut clock, BOARD, "btn_edit");
    assert_eq!(text_control(&front, dialog, "edit_message"), "Field work");
    ui_click(&mut front, &mut clock, dialog, "btn_cancel");
    ui_click(&mut front, &mut clock, BOARD, "btn_cancel");
    answer(
        &mut front,
        &mut clock,
        "party.board.confirm_remove",
        BoxAnswer::No,
    );
    assert!(!m10_requests(&recording).contains(&M10::BoardRemove {}));
    ui_click(&mut front, &mut clock, BOARD, "btn_cancel");
    answer(
        &mut front,
        &mut clock,
        "party.board.confirm_remove",
        BoxAnswer::Yes,
    );
    assert!(m10_requests(&recording).contains(&M10::BoardRemove {}));
    ui_click(&mut front, &mut clock, BOARD, "btn_close");
    trigger(&mut front, &mut clock, 87);
    assert_eq!(text_control(&front, "party_ask_bar", "txt_name"), "Courier");
    ui_click(&mut front, &mut clock, "party_ask_bar", "btn_open");
    assert!(visible(&front, "party_ask"));
    let question = text_control(&front, "party_ask", "text_msg");
    assert!(
        question.contains("Courier") && question.contains("6") && question.contains("Scout class"),
        "{question:?}"
    );
    tap(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert_eq!(text_control(&front, "party_ask_bar", "txt_name"), "Navigator");
    ui_click(&mut front, &mut clock, "party_ask_bar", "btn_open");
    tap(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    trigger(&mut front, &mut clock, 88);
    for (seeker, accept) in [(74, true), (75, false), (76, false)] {
        assert!(m10_requests(&recording).contains(&M10::BoardJoinAnswer { seeker, accept }));
    }
    assert!(!visible(&front, "party_ask"));
    assert!(!visible(&front, "party_ask_bar"));
}

#[test]
fn t_nqp_10_both_party_clients_show_shared_credit_and_experience() {
    let record = QuestRecord {
        quest: 1,
        status: QuestStatus::Active,
        step: 1,
        variant: 0,
        counters: vec![0],
        completions: 0,
        completed_at: None,
    };
    for (own, entity, name, partner, partner_name, experience) in [
        (OWN_ID, OWN, "Courier", SCOUT, "Scout", 36),
        (SCOUT, 11, "Scout", OWN_ID, "Courier", 24),
    ] {
        let script = push(
            WorldScript::new(entity),
            88,
            vec![
                party_info(OWN_ID, 3),
                member(OWN_ID, Some(OWN), "Courier", true),
                member(SCOUT, Some(11), "Scout", false),
                ServerMessage::QuestList {
                    part: 0,
                    parts: 1,
                    records: vec![record.clone()],
                },
                ServerMessage::QuestCounter {
                    quest: 1,
                    index: 0,
                    value: 1,
                },
                ServerMessage::QuestUpdate {
                    record: QuestRecord {
                        status: QuestStatus::Ready,
                        counters: vec![1],
                        ..record.clone()
                    },
                    deleted: false,
                    reason: QuestUpdateReason::Ready,
                },
                ServerMessage::SelfStats {
                    hp: 80,
                    hp_max: 100,
                    mp: 20,
                    mp_max: 40,
                    stats: vec![],
                    experience,
                    hp_source: None,
                    attack_interval: None,
                    attack_reach: None,
                    attack_centre_limit: None,
                },
            ],
        )
        .on_send(
            M10::PartyLeave {},
            [(
                0,
                ServerMessage::PartyRemoved {
                    member: own,
                    reason: PartyRemovedReason::Left,
                },
            )],
        );
        let character = crate::CHARACTERS
            .replace("id = 42", &format!("id = {own}"))
            .replace("Test Player", name);
        let port = crate::StubConfig::parse(crate::fixture::stub(&character, "").as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let (mut front, mut clock, recording) =
            crate::movement_session_with_port(port, &fixture_profile(), "0.05", |content| {
                fixture_tables(content);
                add_quest_table(
                    content,
                    "quest_steps",
                    "[[row]]\nquest=1\nstep=1\nvariant=0\nkills=[{templates=[7],count=1}]",
                );
            });
        trigger(&mut front, &mut clock, 88);
        assert_eq!(front.world_player().unwrap().character.summary.id, own);
        let role = if partner == OWN_ID {
            "static_name_0"
        } else {
            "static_name_1"
        };
        assert_eq!(member_name(&front, role), partner_name);
        assert_eq!(front.world_player().unwrap().character.experience, experience);
        let gain = format!("+{experience} XP");
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == gain)
        );
        crate::run_until(&mut front, &mut clock, |front| visible(front, "quest_complete"));
        assert_eq!(text_control(&front, "quest_complete", "txt_title"), "Field work");
        chat(&mut front, &mut clock, "/leaveparty");
        assert!(m10_requests(&recording).contains(&M10::PartyLeave {}));
    }
}

#[test]
fn t_nqp_party_07_leader_kick_disband_and_refusal_messages() {
    let codes = [
        PartyCode::Declined,
        PartyCode::Blocked,
        PartyCode::Timeout,
        PartyCode::Self_,
        PartyCode::NotFound,
        PartyCode::Busy,
        PartyCode::Pending,
        PartyCode::Full,
        PartyCode::Level,
        PartyCode::Nation,
        PartyCode::Zone,
        PartyCode::Region,
        PartyCode::NotLeader,
        PartyCode::NotMember,
        PartyCode::NotAllowed,
        PartyCode::Other,
    ];
    let script = push(
        WorldScript::new(OWN).at(0, crate::target_spawn(11, EntityKind::Player, 3.0, 3.0, 1, 0)),
        84,
        vec![
            party_info(OWN_ID, 3),
            member(OWN_ID, Some(OWN), "Local", true),
            member(SCOUT, Some(11), "Scout", false),
        ],
    );
    let script = push(
        script,
        85,
        codes
            .into_iter()
            .map(|code| ServerMessage::PartyRefused {
                name: "Scout".into(),
                code,
                detail: None,
            })
            .collect(),
    )
    .on_send(
        M10::PartyKick { member: SCOUT },
        [(
            0,
            ServerMessage::PartyRemoved {
                member: SCOUT,
                reason: PartyRemovedReason::Kicked,
            },
        )],
    )
    .on_send(
        M10::PartyDisband {},
        [(
            0,
            ServerMessage::PartyDisbanded {
                reason: PartyDisbandedReason::Leader,
            },
        )],
    );
    let (mut front, mut clock, recording) = launch(script);
    trigger(&mut front, &mut clock, 84);
    ui_click(&mut front, &mut clock, PARTY, "area_1");
    chat(&mut front, &mut clock, "/invite");
    chat(&mut front, &mut clock, "/invite");
    assert_eq!(
        m10_requests(&recording)
            .iter()
            .filter(|request| matches!(
                request, M10::PartyInvite { name } if name == "Entity 11"
            ))
            .count(),
        1
    );
    let count = front.hud().unwrap().chat_lines(true).count();
    trigger(&mut front, &mut clock, 85);
    assert_eq!(front.hud().unwrap().chat_lines(true).count() - count, codes.len());
    ui_click(&mut front, &mut clock, PARTY, "btn_party");
    assert!(
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.text.contains("Remove Scout"))
    );
    answer(&mut front, &mut clock, "party.confirm", BoxAnswer::No);
    assert!(!m10_requests(&recording).contains(&M10::PartyKick { member: SCOUT }));
    ui_click(&mut front, &mut clock, PARTY, "btn_party");
    answer(&mut front, &mut clock, "party.confirm", BoxAnswer::Yes);
    assert!(m10_requests(&recording).contains(&M10::PartyKick { member: SCOUT }));
    assert!(node(&front, PARTY, "static_name_1").hidden);
    ui_click(&mut front, &mut clock, PARTY, "btn_party");
    assert!(
        front
            .state()
            .boxes
            .iter()
            .any(|posted| posted.text.contains("Disband"))
    );
    answer(&mut front, &mut clock, "party.confirm", BoxAnswer::Yes);
    assert!(m10_requests(&recording).contains(&M10::PartyDisband {}));
    assert!(!visible(&front, PARTY));
}

/// NQP-067 (Q-2057): the HUD command `server` `party_button` runs `btn_party`'s step: the leader is asked
/// `party.confirm_disband` and a Yes sends `PartyDisband`; a member is asked `party.confirm_leave` and a Yes sends
/// `PartyLeave`, never `PartyDisband`. Out of a party it asks nothing.
#[test]
fn t_nqp_party_q2057_party_button_command_runs_the_leave_step() {
    let asked =
        |front: &FrontRuntime, text: &str| front.state().boxes.iter().any(|posted| posted.text == text);
    for leader in [OWN_ID, SCOUT] {
        let script = push(
            WorldScript::new(OWN),
            84,
            vec![
                party_info(leader, 3),
                member(OWN_ID, Some(OWN), "Local", leader == OWN_ID),
                member(SCOUT, Some(11), "Scout", leader == SCOUT),
            ],
        );
        let (mut front, mut clock, recording) = launch(script);
        chat(&mut front, &mut clock, "/partybutton");
        assert!(
            !asked(&front, "Disband the party?") && !asked(&front, "Leave the party?"),
            "no party yet"
        );
        trigger(&mut front, &mut clock, 84);
        chat(&mut front, &mut clock, "/partybutton");
        let (question, request, other) = if leader == OWN_ID {
            ("Disband the party?", M10::PartyDisband {}, M10::PartyLeave {})
        } else {
            ("Leave the party?", M10::PartyLeave {}, M10::PartyDisband {})
        };
        assert!(asked(&front, question), "leader {leader}");
        assert!(!m10_requests(&recording).contains(&request), "asks first");
        answer(&mut front, &mut clock, "party.confirm", BoxAnswer::Yes);
        assert!(m10_requests(&recording).contains(&request), "leader {leader}");
        assert!(!m10_requests(&recording).contains(&other), "leader {leader}");
    }
}

#[test]
fn t_nqp_01_08_zone_handover_keeps_roster_and_closes_board_without_a_request() {
    let script = push(
        WorldScript::new(OWN),
        90,
        vec![
            party_info(OWN_ID, 3),
            member(OWN_ID, Some(OWN), "Local", true),
            member(SCOUT, None, "Scout", false),
            listing(0, 1, vec![entry(80, "Applicant", BoardKind::Seeker)]),
            ServerMessage::BoardJoinAsked {
                from: 80,
                name: "Applicant".into(),
                level: 7,
                class: 9,
            },
        ],
    )
    .on_send(
        ClientMessage::Emote { action: 91 },
        [
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 16,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ),
            (4, ServerMessage::ZoneEntered { zone: 16 }),
            (5, listing(0, 1, vec![entry(81, "Late list", BoardKind::Seeker)])),
        ],
    );
    let (mut front, mut clock, recording) = launch(script);
    trigger(&mut front, &mut clock, 90);
    assert!(visible(&front, BOARD) && visible(&front, "party_ask_bar"));
    ui_click(&mut front, &mut clock, "party_ask_bar", "btn_open");
    assert!(visible(&front, "party_ask"));
    trigger(&mut front, &mut clock, 91);
    crate::run_until(&mut front, &mut clock, |front| {
        front.screen() == crate::Screen::World && front.world_player().is_some_and(|player| player.zone == 16)
    });
    advance(&mut front, &mut clock, 4);
    assert!(visible(&front, PARTY));
    assert_eq!(member_name(&front, "static_name_1"), "Scout");
    for window in [BOARD, "party_ask", "party_ask_bar"] {
        assert!(!visible(&front, window));
    }
    chat(&mut front, &mut clock, "/recruit");
    assert!(m10_requests(&recording).is_empty());
}

#[test]
fn t_map_557_clan_refusals_and_results_use_distinct_messages() {
    let script = push(
        WorldScript::new(OWN),
        101,
        vec![
            ServerMessage::PartyRefused {
                name: "Scout".into(),
                code: PartyCode::Clan,
                detail: None,
            },
            ServerMessage::PartyResult {
                code: PartyCode::ClanZone,
                detail: None,
            },
        ],
    );
    let (mut front, mut clock, _) = launch(script);
    trigger(&mut front, &mut clock, 101);
    let lines: Vec<_> = front
        .hud()
        .unwrap()
        .chat_lines(true)
        .map(|line| line.text.as_str())
        .collect();
    assert!(lines.contains(&"Only members of the leader's clan can join this party."));
    assert!(lines.contains(&"Only members of the same clan can form a party here."));
}

#[test]
fn t_nqp_066_colours_party_lines_and_skips_empty_strings() {
    let source = fixture_profile()
        .with(
            "profile/ui/quests_party.toml",
            "[nqp.party]\nline_colour=0xff123456\nblocked_colour=0xff345678",
        )
        .with("strings/en/party.toml", "'party.removed.zone' = ''");
    let script = push(
        WorldScript::new(OWN),
        102,
        vec![
            ServerMessage::PartyInvited {
                from: SCOUT,
                name: "Scout".into(),
                level: 9,
                class: 9,
                expires: 60,
            },
            ServerMessage::PartyResult {
                code: PartyCode::Ok,
                detail: None,
            },
            ServerMessage::PartyRemoved {
                member: OWN_ID,
                reason: PartyRemovedReason::Zone,
            },
        ],
    );
    let (mut front, mut clock, recording) = crate::movement_session_from(script, &source, fixture_tables);
    front
        .settings_store()
        .commit("social.refuse_party", true.into())
        .unwrap();
    let before = front.hud().unwrap().chat_lines(true).count();
    trigger(&mut front, &mut clock, 102);
    let lines: Vec<_> = front.hud().unwrap().chat_lines(true).collect();
    assert_eq!(lines.len() - before, 2);
    assert!(
        lines
            .iter()
            .any(|line| line.text == "Party invitations are blocked." && line.colour == 0xff345678)
    );
    assert!(
        lines
            .iter()
            .any(|line| line.text == "Party action completed." && line.colour == 0xff123456)
    );
    assert!(m10_requests(&recording).contains(&M10::PartyAnswer {
        from: SCOUT,
        accept: false,
        blocked: true
    }));
}

#[test]
fn t_nqp_064_repeat_and_non_leader_invites_print_failure() {
    let script = push(
        WorldScript::new(OWN).at(0, crate::target_spawn(11, EntityKind::Player, 3.0, 3.0, 1, 0)),
        103,
        vec![
            party_info(OWN_ID, 3),
            member(OWN_ID, Some(OWN), "Local", true),
            member(SCOUT, Some(11), "Scout", false),
        ],
    );
    let script = push(script, 104, vec![ServerMessage::PartyLeader { member: SCOUT }]);
    let (mut front, mut clock, recording) = launch(script);
    trigger(&mut front, &mut clock, 103);
    ui_click(&mut front, &mut clock, PARTY, "area_1");
    chat(&mut front, &mut clock, "/invite");
    chat(&mut front, &mut clock, "/invite");
    let failures = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .filter(|line| line.text == "Entity 11 could not be invited." && line.colour == 0xffffff00)
            .count()
    };
    assert_eq!(failures(&front), 1);
    advance(&mut front, &mut clock, 64);
    trigger(&mut front, &mut clock, 104);
    chat(&mut front, &mut clock, "/invite");
    assert_eq!(failures(&front), 2);
    assert_eq!(
        m10_requests(&recording)
            .iter()
            .filter(|request| matches!(request, M10::PartyInvite { .. }))
            .count(),
        1
    );
}

/// The fixture with `nqp.party.recruit_at` = 2: a leader's party of two opens the board's party dialog (NQP-066).
fn recruit_profile() -> cs_profile::MemorySource {
    fixture_profile().with(
        "profile/ui/quests_party.toml",
        "[nqp.party]\nrecruit_at=2\n[nqp.board]\noff_zones=[]",
    )
}

fn board_control(front: &FrontRuntime, window: &str, role: &str) -> cs_ui::NodeId {
    front.hud().unwrap().m10_control(window, role).unwrap()
}

// T-UIS-07 (UIS-023, Q-2484), NQP-066, NQP-074: the case found by hand with two players. A party forms and the
// party dialog opens by itself, before the list has shown the board; once the list shows the board, the dialog is
// its attached popup, directly in front with focus. Clicks on the board, its close button included, leave both
// open and the dialog in front; typed text goes into `edit_message` and no key binding runs; Cancel closes the
// dialog and the board's close button works afterwards. With Escape instead, the first Escape closes the dialog
// and the second the board. Nothing is registered.
#[test]
fn t_uis_07_q2484_the_recruit_dialog_opened_before_the_board_is_its_attached_popup() {
    let dialog = "board_party_dialog";
    for escape in [false, true] {
        let script = push(
            WorldScript::new(OWN),
            105,
            vec![
                party_info(OWN_ID, 3),
                member(OWN_ID, Some(OWN), "Local", true),
                member(SCOUT, None, "Scout", false),
            ],
        );
        let script = push(script, 106, vec![listing(0, 1, vec![])]);
        let (mut front, mut clock, recording) =
            crate::movement_session_from(script, &recruit_profile(), fixture_tables);
        trigger(&mut front, &mut clock, 105);
        assert!(visible(&front, dialog));
        assert!(
            !visible(&front, BOARD),
            "the dialog opens before the list shows the board"
        );
        let edit = board_control(&front, dialog, "edit_message");
        let tree = |front: &FrontRuntime| {
            let id = front.ui.windows.named_window(dialog).unwrap();
            front.ui.windows.window(id).unwrap().tree.focused_entry()
        };
        assert_eq!(
            tree(&front),
            Some(edit),
            "the entry has the keyboard as the dialog shows"
        );
        assert!(m10_requests(&recording).contains(&list_query(0, BoardQueryKind::All, None, 0)));
        trigger(&mut front, &mut clock, 106);
        assert!(visible(&front, BOARD));
        crate::child_dialogs::assert_in_front(&front, dialog, BOARD, "the list shows the board");
        assert_eq!(tree(&front), Some(edit));
        if escape {
            tap(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            assert!(!visible(&front, dialog));
            assert!(visible(&front, BOARD));
            tap(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            assert!(!visible(&front, BOARD));
        } else {
            let child = crate::child_dialogs::ChildDialog {
                dialog,
                owner: BOARD,
                entry: Some((edit, "hi")),
                cancel: board_control(&front, dialog, "btn_cancel"),
                close: Some(board_control(&front, BOARD, "btn_close")),
            };
            crate::child_dialogs::check(&mut front, &mut clock, &child);
        }
        assert!(
            !m10_requests(&recording)
                .iter()
                .any(|request| matches!(request, M10::BoardRegister { .. })),
            "escape = {escape}"
        );
    }
}

// T-UIS-07 (UIS-023, Q-2484), NQP-073, NQP-074: the seeker dialog that Register opens is the board's attached popup,
// as the party dialog is.
#[test]
fn t_uis_07_q2484_the_seeker_dialog_takes_the_boards_clicks_and_keys() {
    let query = list_query(0, BoardQueryKind::All, None, 0);
    let script = WorldScript::new(OWN).on_send(query, [(0, listing(0, 1, vec![]))]);
    let (mut front, mut clock, recording) = launch(script);
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    ui_click(&mut front, &mut clock, BOARD, "btn_register");
    let dialog = "board_seeker_dialog";
    assert!(visible(&front, dialog));
    let child = crate::child_dialogs::ChildDialog {
        dialog,
        owner: BOARD,
        entry: Some((board_control(&front, dialog, "edit_message"), "hi")),
        cancel: board_control(&front, dialog, "btn_cancel"),
        close: Some(board_control(&front, BOARD, "btn_close")),
    };
    crate::child_dialogs::check(&mut front, &mut clock, &child);
    assert!(
        !m10_requests(&recording)
            .iter()
            .any(|request| matches!(request, M10::BoardRegister { .. }))
    );
}

// T-UIS-07 (UIS-023, Q-2484), NQP-073, NQP-074: the removal question, asked in a box with this layout, belongs to
// the board: clicks on the board's Register, Refresh and close leave the question asked and do nothing, a typed key
// leaves it asked, its No at its place on the screen closes it without a removal, and the board's close button
// works afterwards.
#[test]
fn t_uis_07_q2484_the_removal_question_takes_the_boards_clicks() {
    let query = list_query(0, BoardQueryKind::All, None, 0);
    let script = WorldScript::new(OWN).on_send(query, [(0, listing(0, 1, vec![]))]);
    let (mut front, mut clock, recording) = launch(script);
    chat(&mut front, &mut clock, "/recruit");
    crate::run_until(&mut front, &mut clock, |front| visible(front, BOARD));
    ui_click(&mut front, &mut clock, BOARD, "btn_cancel");
    let asked = |front: &FrontRuntime| {
        front
            .ui
            .messages
            .focused()
            .filter(|question| question.request().role == "party.board.confirm_remove")
            .map(|question| question.tree.node(question.tree.root().unwrap()).unwrap().rect)
    };
    let [l, t, r, b] = asked(&front).expect("the removal is asked");
    let sent = m10_requests(&recording).len();
    for role in ["btn_register", "btn_refresh", "btn_close"] {
        let place = crate::child_dialogs::centre(&front, BOARD, board_control(&front, BOARD, role));
        let covered = place.x >= f64::from(l)
            && place.x < f64::from(r)
            && place.y >= f64::from(t)
            && place.y < f64::from(b);
        if covered {
            continue;
        }
        crate::child_dialogs::click_at(&mut front, &mut clock, place);
        assert!(asked(&front).is_some(), "{role}: the question is still asked");
        assert!(visible(&front, BOARD), "{role}");
        assert!(!visible(&front, "board_seeker_dialog"), "{role}");
    }
    assert_eq!(m10_requests(&recording).len(), sent, "the board sent nothing");
    crate::child_dialogs::type_keys(&mut front, &mut clock, "j");
    assert!(asked(&front).is_some());
    let no = {
        let question = front.ui.messages.focused().unwrap();
        let [l, t, r, b] = question
            .tree
            .node(question.tree.find(["no"]).unwrap())
            .unwrap()
            .rect;
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        }
    };
    crate::child_dialogs::click_at(&mut front, &mut clock, no);
    assert!(asked(&front).is_none());
    assert!(visible(&front, BOARD));
    let close = crate::child_dialogs::centre(&front, BOARD, board_control(&front, BOARD, "btn_close"));
    crate::child_dialogs::click_at(&mut front, &mut clock, close);
    assert!(!visible(&front, BOARD));
    assert!(!m10_requests(&recording).contains(&M10::BoardRemove {}));
}

#[test]
fn t_nqp_066_recruit_at_skips_excluded_zones() {
    for (off_zones, expected) in [("[]", true), ("[14]", false)] {
        let source = fixture_profile().with(
            "profile/ui/quests_party.toml",
            format!("[nqp.party]\nrecruit_at=2\n[nqp.board]\noff_zones={off_zones}"),
        );
        let script = push(
            WorldScript::new(OWN),
            105,
            vec![
                party_info(OWN_ID, 3),
                member(OWN_ID, Some(OWN), "Local", true),
                member(SCOUT, None, "Scout", false),
            ],
        );
        let (mut front, mut clock, recording) = crate::movement_session_from(script, &source, fixture_tables);
        trigger(&mut front, &mut clock, 105);
        assert_eq!(visible(&front, "board_party_dialog"), expected);
        assert_eq!(
            m10_requests(&recording).contains(&list_query(0, BoardQueryKind::All, None, 0)),
            expected
        );
    }
}

#[test]
fn t_nqp_060_party_rebuild_snaps_bars_and_vitals_animate() {
    let starts = vec![
        party_info(OWN_ID, 3),
        member(OWN_ID, Some(OWN), "Local", true),
        member(SCOUT, None, "Scout", false),
        member(72, None, "Courier", false),
    ];
    let vitals = |member| ServerMessage::PartyVitals {
        vitals: vec![PartyVital {
            member,
            hp: 10,
            hp_max: 100,
            mp: 8,
            mp_max: 40,
        }],
    };
    let script = push(WorldScript::new(OWN), 106, starts);
    let script = push(script, 107, vec![vitals(SCOUT), vitals(72)]);
    let script = push(
        script,
        108,
        vec![ServerMessage::PartyRemoved {
            member: SCOUT,
            reason: PartyRemovedReason::Left,
        }],
    );
    let script = push(script, 109, vec![member(72, None, "Courier", false)]);
    let script = push(script, 110, vec![vitals(72)]);
    let (mut front, mut clock, _) = launch(script);
    trigger(&mut front, &mut clock, 106);
    assert_eq!(percent(&front, "progress_hp_1"), 80.0);
    assert_eq!(percent(&front, "progress_mp_1"), 50.0);
    trigger(&mut front, &mut clock, 107);
    assert!((70.0..80.0).contains(&percent(&front, "progress_hp_1")));
    trigger(&mut front, &mut clock, 108);
    assert_eq!(member_name(&front, "static_name_1"), "Courier");
    assert_eq!(percent(&front, "progress_hp_1"), 10.0);
    trigger(&mut front, &mut clock, 109);
    trigger(&mut front, &mut clock, 110);
    ui_click(&mut front, &mut clock, PARTY, "btn_up_1");
    assert_eq!(member_name(&front, "static_name_0"), "Courier");
    assert_eq!(percent(&front, "progress_hp_0"), 10.0);
    assert_eq!(percent(&front, "progress_mp_0"), 20.0);
}

#[test]
fn t_nqp_07_party_leader_moves_and_promotion_of_self_is_silent() {
    let script = push(
        WorldScript::new(OWN),
        120,
        vec![
            party_info(OWN_ID, 3),
            member(OWN_ID, Some(OWN), "Local", true),
            member(72, None, "Courier", false),
            member(SCOUT, None, "Scout", false),
        ],
    );
    let script = push(script, 121, vec![ServerMessage::PartyLeader { member: SCOUT }]);
    let script = push(script, 122, vec![ServerMessage::PartyLeader { member: OWN_ID }]);
    let (mut front, mut clock, _) = launch(script);
    trigger(&mut front, &mut clock, 120);
    let messages = |front: &FrontRuntime| front.hud().unwrap().chat_lines(true).count();
    let before = messages(&front);
    trigger(&mut front, &mut clock, 121);
    assert_eq!(member_name(&front, "static_name_0"), "Scout");
    assert_eq!(member_name(&front, "static_name_1"), "Local");
    assert_eq!(member_name(&front, "static_name_2"), "Courier");
    assert_eq!(messages(&front), before + 1);
    trigger(&mut front, &mut clock, 122);
    assert_eq!(member_name(&front, "static_name_0"), "Local");
    assert_eq!(messages(&front), before + 1);
}

#[test]
fn t_nqp_07_own_party_vitals_follow_self_stats_and_animate() {
    let script = push(
        WorldScript::new(OWN),
        120,
        vec![
            ServerMessage::SelfStats {
                hp: 80,
                hp_max: 100,
                mp: 40,
                mp_max: 50,
                stats: vec![],
                experience: 0,
                hp_source: None,
                attack_interval: None,
                attack_reach: None,
                attack_centre_limit: None,
            },
            party_info(OWN_ID, 3),
            member(OWN_ID, Some(OWN), "Local", true),
        ],
    );
    let script = push(
        script,
        121,
        vec![ServerMessage::SelfStats {
            hp: 10,
            hp_max: 100,
            mp: 10,
            mp_max: 100,
            stats: vec![],
            experience: 0,
            hp_source: None,
            attack_interval: None,
            attack_reach: None,
            attack_centre_limit: None,
        }],
    );
    let script = push(
        script,
        122,
        vec![
            ServerMessage::LevelChange {
                id: OWN,
                level: 7,
                own: None,
            },
            ServerMessage::ClassChanged { id: OWN, class: 9 },
        ],
    );
    let (mut front, mut clock, _) = launch(script);
    trigger(&mut front, &mut clock, 120);
    let hp = percent(&front, "progress_hp_0");
    let mp = percent(&front, "progress_mp_0");
    assert_eq!([hp, mp], [80.0, 80.0]);
    trigger(&mut front, &mut clock, 121);
    assert!((10.0..hp).contains(&percent(&front, "progress_hp_0")));
    assert!((10.0..mp).contains(&percent(&front, "progress_mp_0")));
    advance(&mut front, &mut clock, 45);
    assert_eq!(percent(&front, "progress_hp_0"), 10.0);
    assert_eq!(percent(&front, "progress_mp_0"), 10.0);
    trigger(&mut front, &mut clock, 122);
    assert_eq!(node(&front, PARTY, "txt_level_0").text.as_deref(), Some("7"));
    let mut draw = cs_ui::draw::UiDrawList::default();
    front.draw_ui(&mut draw);
    assert!(
        draw.quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some("tex/fixture-class.ktx2"))
    );
}

#[test]
fn t_nqp_064_quiet_invites_send_without_success_or_repeat_feedback() {
    let script = push(
        WorldScript::new(OWN).at(0, crate::target_spawn(11, EntityKind::Player, 3.0, 3.0, 1, 0)),
        120,
        vec![
            party_info(OWN_ID, 3),
            member(OWN_ID, Some(OWN), "Local", true),
            member(SCOUT, Some(11), "Scout", false),
        ],
    );
    let (mut front, mut clock, recording) = launch(script);
    trigger(&mut front, &mut clock, 120);
    ui_click(&mut front, &mut clock, PARTY, "area_1");
    let before = front.hud().unwrap().chat_lines(true).count();
    chat(&mut front, &mut clock, "/invitequiet");
    chat(&mut front, &mut clock, "/invitequiet");
    assert_eq!(front.hud().unwrap().chat_lines(true).count(), before);
    assert_eq!(
        m10_requests(&recording)
            .iter()
            .filter(|request| matches!(request, M10::PartyInvite { .. }))
            .count(),
        1
    );
}

#[test]
fn t_inp_06_nearest_party_key_targets_dead_members_and_turns() {
    let source = fixture_profile().with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction='target_nearest_party'\nkeys=['F8']",
    );
    let script = WorldScript::new(OWN)
        .at(0, crate::target_spawn(11, EntityKind::Player, 3.0, 0.0, 1, 0))
        .at(0, crate::target_spawn(12, EntityKind::Player, 8.0, 0.0, 1, 0))
        .at(1, ServerMessage::Death { id: 11, killer: None });
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, fixture_tables);
    advance(&mut front, &mut clock, 10);
    front.set_world_party(vec![OWN, 12, 11]);
    let heading = front.world_controls().unwrap().mover.heading;
    crate::press_target(
        &mut front,
        &mut clock,
        &mut crate::PickFixture::default(),
        KeyCode::F8,
    );
    assert_eq!(
        front.world_target(),
        Some(cs_client::world::pick::Selection::Entity(11))
    );
    assert_ne!(front.world_controls().unwrap().mover.heading, heading);
}
