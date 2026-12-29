//! Headless clan window and presentation coverage (T-CSC-01 through T-CSC-06, T-CSC-16).

use std::fmt::Write;

use cs_client::{
    front::{FrontRuntime, ScreenAction, roles::FrontContent},
    session::{
        m11::ClientMessage as Request,
        messages::{ServerMessage as Reply, SocialClan, SocialTag, state_bits},
        social::*,
        stub::{WorldRecording, WorldRequest},
    },
};
use cs_engine::frame::FrameLoop;
use cs_formats::{
    layout::{self, LayoutNode, NodeKind, registry},
    table::{KeyRef, Lookup, Table, source},
};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, KeyEvent, LogicalKey, MouseButton, NamedKey,
    PhysicalKey, TextEvent, WheelSteps,
};
use cs_profile::{MemorySource, ProfileSource, engine::engine_tables};
use cs_ui::{
    BoxAnswer,
    controls::{ControlState, list::List},
    tree::UiNode,
};

use super::{OTHER, OWN, WorldScript, key, movement_session_from, run_until};

const STRINGS: &str = r#"
"clans.no_clan" = "Waiting for members"
"clans.member_count" = "{count}/{max}"
"clans.create.prompt" = "Choose a clan name"
"clans.create.taken" = "Choose another name"
"clans.create.confirm" = "Create this clan for {cost}?"
"clans.create.in_clan" = "Already joined"
"clans.create.cost_line" = "Paid {amount}"
"clans.invite.question" = "{name} invites you to {clan}"
"clans.leave.chief_confirm" = "Leave as chief?"
"clans.disband.confirm" = "Disband the clan?"
"clans.remove_confirm" = "Remove {name}?"
"clans.event.joined" = "{name} joined {other} {value}"
"clans.event.chief" = "{name} is chief"
"clans.event.removed_self" = "Removed from the clan"
"clans.transfer.info" = "Transfer {clan} from {name}"
"clans.transfer.none" = "No candidates"
"clans.points.too_low_text" = "Counter too low"
"clans.points.too_high_text" = "Donation too high"
"clans.points.method_text.auto" = "Automatic contributions"
"clans.war.war.waiting" = "Waiting for {clan}"
"clans.war.battle.waiting" = "Waiting for {clan} to battle"
"clans.war.war.question" = "Fight {name} of {clan} in a war?"
"clans.war.battle.question" = "Fight {name} of {clan} in a battle?"
"alliances.count_text" = "Leading {count}"
"alliances.count_text_member" = "Allied with {count}"
"alliances.invite.question" = "Join {clan} with {name}?"
"alliances.leave_confirm" = "Leave the alliance?"
"clan_test.name_invalid" = "Invalid name {name}"
"clan_test.result" = "[{amount}] [{max}]"
"clan_test.detail" = "Detail {detail}"
"clan_test.duty" = "Chief"
"clan_test.field" = "Clan chief"
"clan_test.grade" = "Grade {grade}"
"clan_test.offline" = "Offline"
"clan_test.balance" = "{counter} / {points} / {points_div}"
"clan_test.confirm_a" = "Donate {amount}?"
"clan_test.confirm_b" = "Confirm {amount_words}?"
"clan_test.leave" = "leaveclan"
"clan_test.disband" = "disbandclan"
"clan_test.notice" = "clannotice"
"clan_test.create" = "createclan"
"clan_test.war" = "Opponent {clan} {wins}/{losses}"
"clan_test.battle" = "battle"
"clan_test.surrender" = "surrender"
"clan_test.check" = "Battle refused against {name}"
"clan_test.surrender_check" = "Surrender refused"
"#;

const SOCIAL: &str = r#"
[clans]
create_cost = 75
donate_min_counter = 5
donate_max = 100
offline_duty = "clan_test.offline"
invite.box_timeout = 0.5
points.divisor = 10
points.fields = [{control="text_realm", text="clan_test.balance"}]
points.confirms = ["clan_test.confirm_a","clan_test.confirm_b"]
duty_symbols = [{duty=3,nation=1,texture="ui/clans/duty.png"}]
symbol.draw_size = [18, 14]
symbol.placeholder = "ui/clans/crest.png"
title_cloak = {title=8, cloak=7}
cloak_hidden_zones = [14]

[rankings]
mark_textures = [{ mark=9, texture="ui/clans/rank.png" }]
mark_wide = [9]

[social]
results = [
    {action="clan_create",code="name_invalid",text="clan_test.name_invalid"},
    {action="clan_duty",code="*",text="clan_test.result",colour=0xff112233},
    {action="*",code="limit",text="clan_test.result"},
]

[social.windows.clan]
search=["controls"]
ids={btn_clan_refresh="refresh", Text_ClansName="clan_label"}
"#;

const PAGE: &[&str] = &[
    "clan_label",
    "Text_clan_Duty",
    "Text_clan_MemberCount",
    "Text_ClansGrade",
    "image_grade00",
    "image_grade01",
    "img_symbol",
    "List_clan_Grade",
    "List_clan_ChrID",
    "List_clan_Level",
    "List_clan_Job",
    "scrollbar_list",
    "refresh",
    "btn_clan_admit",
    "Btn_clan_Appoint",
    "Btn_clan_Remove",
    "btn_clan_whisper",
    "btn_Clan_party",
    "Btn_clan_transfer",
    "btn_union",
    "btn_clan_save",
    "btn_clan_point",
    "text_notice",
];

const ALLIANCE: &[&str] = &[
    "text_membercount",
    "text_knightsname",
    "text_knights_duty",
    "text_knightsgrade",
    "img_symbol",
    "list_member",
    "list_count",
    "btn_refresh",
    "btn_union_chat",
    "btn_knights_chat",
    "btn_knights",
    "btn_knights_admit",
    "btn_remove",
    "btn_knights_join",
    "btn_knights_leave",
];

fn node(id: &str, rect: [i32; 4], kind: NodeKind, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode {
        id: id.into(),
        rect,
        kind,
        children,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
    }
}

fn layout_source(social: &str) -> MemorySource {
    let hud = cs_testdata::hud::HUD
        .replace(
            "cmd.list = [",
            r#"cmd.list = [
            { word = "clan_test.leave", action = "social", arg = "clan_leave" },
            { word = "clan_test.disband", action = "social", arg = "clan_disband" },
            { word = "clan_test.notice", action = "social", arg = "clan_notice" },
            { word = "clan_test.create", action = "social", arg = "clan_create" },
            { word = "clan_test.battle", action = "social", arg = "clan_battle" },
            { word = "clan_test.surrender", action = "social", arg = "clan_surrender" },"#,
        )
        .replace(
            r#"action = "window", arg = "inventory""#,
            r#"action = "window", arg = "clan""#,
        );
    let mut source = cs_testdata::hud::source(&hud, false).unwrap();
    source.insert(
        "fonts/clan-fixture.ttf",
        include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    for namespace in ["clans", "alliances", "clan_test"] {
        let prefix = format!("\"{namespace}.");
        let rows = STRINGS
            .lines()
            .filter(|line| line.starts_with(&prefix))
            .collect::<Vec<_>>()
            .join("\n");
        source.insert(format!("strings/en/{namespace}.toml"), rows.into_bytes());
    }
    let bindings_id = cs_profile::engine::controls::BINDINGS_FILE;
    let bindings = String::from_utf8(source.read(bindings_id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(
        bindings_id,
        format!("{bindings}\n[[bind]]\naction='window:clan'\nkeys=['KeyH']\n").into_bytes(),
    );
    source.insert("profile/social.toml", social.as_bytes().to_vec());
    source.insert(cs_profile::MANIFEST_ID, b"name='test-clans'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','social']\n".to_vec());
    let mut registry: toml::Table = toml::from_str(
        std::str::from_utf8(
            &source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();

    let shared_box = layout::read(
        &source
            .read("ui/message.cslayout", cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    let mut shared_box = shared_box;
    shared_box.root.children.push(node(
        "cancel",
        [70, 45, 130, 75],
        NodeKind::Button {
            mode: Default::default(),
            hit: None,
        },
        vec![],
    ));
    source.insert("ui/message.cslayout", layout::write(&shared_box).unwrap());

    let alt: Vec<_> = PAGE
        .iter()
        .map(|id| match *id {
            "clan_label" => "Text_ClansName",
            "refresh" => "btn_clan_refresh",
            id => id,
        })
        .collect();
    let windows = [
        (
            "status",
            &[
                "btn_clan",
                "btn_clan_active",
                "btn_knights",
                "btn_knights_active",
                "btn_close",
            ][..],
        ),
        ("clan", PAGE),
        ("clan_alt", alt.as_slice()),
        ("alliance_leader", ALLIANCE),
        ("alliance_member", ALLIANCE),
        ("clan_name", &["Text_Message", "Edit_Clan", "btn_yes", "btn_no"]),
        (
            "clan_points",
            &["text_realm", "text_clan", "edit_point", "btn_save", "btn_close"],
        ),
        ("clan_points_menu", &["btn_method", "btn_list", "btn_cancel"]),
        (
            "clan_donations",
            &[
                "List_clan_ID",
                "List_clan_Point",
                "scrollbar_list",
                "btn_confirm",
                "btn_close",
            ],
        ),
        (
            "clan_points_method",
            &["btn_autosave", "btn_freesave", "btn_confirm", "btn_close"],
        ),
        (
            "clan_transfer",
            &[
                "text_info",
                "btn_0",
                "text_0",
                "btn_1",
                "text_1",
                "btn_2",
                "text_2",
                "btn_confirm",
                "btn_close",
            ],
        ),
    ];
    let field = |id: &str, l: i32, t: i32| {
        let lower = id.to_ascii_lowercase();
        let font = layout::Font {
            role: "ui".into(),
            size: 12.0,
            bold: false,
            italic: false,
        };
        let text = layout::Text {
            font: font.clone(),
            colour: u32::MAX,
            text: None,
            line_spacing: 0,
            single_line: true,
            align: Default::default(),
            valign: Default::default(),
            shadow: false,
        };
        let button = NodeKind::Button {
            mode: Default::default(),
            hit: None,
        };
        let mut rect = [l, t, l + 110, t + 22];
        let mut children = Vec::new();
        let kind = if lower.starts_with("btn_") || lower == "refresh" {
            button
        } else if lower.starts_with("list_") {
            rect[3] += 7;
            NodeKind::List {
                font,
                row_colour: u32::MAX,
            }
        } else if lower.starts_with("edit_") {
            NodeKind::Entry(layout::Entry {
                text,
                password: false,
                digits: false,
                multi_line: false,
                auto_scroll: true,
                replace_on_first_key: false,
                max_bytes: 48,
            })
        } else if lower == "scrollbar_list" {
            children.push(node(
                "slider",
                [0, 0, 90, 18],
                NodeKind::Slider { vertical: false },
                vec![node("thumb", [l, t, l + 14, t + 18], button, vec![])],
            ));
            NodeKind::Scrollbar { vertical: false }
        } else if lower.starts_with("img_") || lower.starts_with("image_") {
            NodeKind::Image {
                texture: None,
                uv: [0.0, 0.0, 1.0, 1.0],
                animated: false,
                fps: 0.0,
            }
        } else {
            NodeKind::Text(text)
        };
        node(id, rect, kind, children)
    };
    for (name, controls) in windows {
        let path = format!("ui/clans/{name}.cslayout");
        let window = NodeKind::Window { styles: Vec::new() };
        let mut children: Vec<_> = controls
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let l = 5 + (i % 4) as i32 * 117;
                let t = 5 + (i / 4) as i32 * 30;
                field(id, l, t)
            })
            .collect();
        if name == "clan" {
            children = vec![node("controls", [0, 0, 480, 196], window.clone(), children)];
        }
        let mut root = node(name, [0, 0, 480, 198], window, children);
        if name == "clan_points_menu" {
            root.drag = Some([0, 0, 480, 4]);
        }
        source.insert(
            &path,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [800, 600],
                root,
            })
            .unwrap(),
        );
        let place = if name == "status" {
            "[80,100]"
        } else if name.starts_with("alliance") || matches!(name, "clan" | "clan_alt") {
            "[80,320]"
        } else {
            "[110,200]"
        };
        registry.insert(
            name.into(),
            toml::from_str::<toml::Table>(&format!(
                "layout={path:?}\nplace={{anchor={{edge='top-left',offset={place}}}}}"
            ))
            .unwrap()
            .into(),
        );
    }
    source.insert(
        registry::ASSET_ID,
        toml::to_string(&registry).unwrap().into_bytes(),
    );
    source
}

fn add_table(content: &mut FrontContent, name: &str, rows: &str) {
    let engine = engine_tables().unwrap();
    let schema = engine.get(name).unwrap();
    let record = source::compile_with_schema(
        schema,
        &format!("tables/{name}.toml"),
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    content.tables.insert(
        name.into(),
        Table::from_bytes_expecting(&record.bytes, schema).unwrap(),
    );
}

fn tables(content: &mut FrontContent) {
    add_table(
        content,
        "clan_duties",
        r#"
[[row]]
id=1
label="clan_test.duty"
field_label="clan_test.field"
permissions=["invite","remove","appoint","notice","disband","transfer","alliance","points_method"]
"#,
    );
    add_table(
        content,
        "clan_tiers",
        r#"
[[row]]
id=2
grade_text="clan_test.grade"
display_grade=4
picture="ui/clans/grade.png"
features=["alliance","donate","symbol"]
cloak_emblem_max_grade=2
[[row]]
id=3
grade_text="clan_test.grade"
features=["alt_page","alliance","donate"]
"#,
    );
    add_table(
        content,
        "clan_cloaks",
        r#"
[[row]]
id=6
plug_model=501
texture="ui/clans/cloth.png"
blend_texture="ui/clans/overlay.png"
tier=2
grade=1
[[row]]
id=7
plug_model=502
tier=3
grade=2
"#,
    );
}

fn clan(grade: u8, tier: u8, alliance: u32, leader: bool, notice: &str) -> Reply {
    Reply::ClanInfo {
        duty: 1,
        clan: Some(ClanRecord {
            id: 7,
            name: "Harbor".into(),
            nation: 1,
            tier,
            grade,
            ranking: 0,
            points: 0,
            members: 45,
            member_max: 50,
            alliance,
            alliance_leader: leader,
            symbol: 0,
            notice: notice.into(),
            method: ClanMethod::Free,
            cloak: 0,
            cloak_colour: 0,
            wins: 0,
            losses: 0,
        }),
    }
}

fn window(front: &FrontRuntime, name: &str) -> cs_ui::windows::WindowId {
    front.ui.windows.named_window(name).unwrap()
}

fn control(front: &FrontRuntime, name: &str, control: &str) -> cs_ui::NodeId {
    front
        .hud()
        .unwrap()
        .m11_control(name, control)
        .or_else(|| {
            front
                .ui
                .windows
                .window(window(front, name))?
                .tree
                .find(control.split('/'))
        })
        .unwrap()
}

fn ui_node<'a>(front: &'a FrontRuntime, name: &str, id: &str) -> &'a UiNode {
    front
        .ui
        .windows
        .window(window(front, name))
        .unwrap()
        .tree
        .node(control(front, name, id))
        .unwrap()
}

fn text<'a>(front: &'a FrontRuntime, name: &str, id: &str) -> &'a str {
    ui_node(front, name, id).text.as_deref().unwrap_or_default()
}

fn list<'a>(front: &'a FrontRuntime, name: &str, control: &str) -> &'a List {
    match &ui_node(front, name, control).control {
        ControlState::List(list) => Some(list),
        _ => None,
    }
    .unwrap()
}

fn visible(front: &FrontRuntime, name: &str) -> bool {
    front
        .ui
        .windows
        .window(window(front, name))
        .unwrap()
        .accepts_input()
}

fn open_page(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    for down in [true, false] {
        key(front, KeyCode::KeyH, down);
        clock.run(front);
    }
}

fn click(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, id: &str) {
    let [l, t, r, b] = ui_node(front, name, id).rect;
    pointer(
        front,
        clock,
        CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + (b - t).min(14) / 2),
        },
    );
    clock.run(front);
}

fn pointer(front: &mut FrontRuntime, clock: &mut FrameLoop, position: CursorPosition) {
    front.queue_input(InputEvent::CursorMoved(position));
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

fn enter(front: &mut FrontRuntime, clock: &mut FrameLoop) {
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
    }
}

fn type_text(front: &mut FrontRuntime, clock: &mut FrameLoop, value: &str) {
    front.queue_input(InputEvent::Text(TextEvent::Chars(value.into())));
    clock.run(front);
}

fn command(front: &mut FrontRuntime, clock: &mut FrameLoop, value: &str) {
    enter(front, clock);
    type_text(front, clock, value);
    enter(front, clock);
}

fn requests(recording: &WorldRecording) -> Vec<Request> {
    recording
        .requests()
        .into_iter()
        .filter_map(|entry| match entry.request {
            WorldRequest::M11(request) => Some(request),
            _ => None,
        })
        .collect()
}

fn box_text(front: &FrontRuntime, role: &str) -> Option<String> {
    front
        .state()
        .boxes
        .into_iter()
        .find(|posted| posted.role == role)
        .map(|posted| posted.text)
}

fn answer(front: &mut FrontRuntime, clock: &mut FrameLoop, role: &str, answer: BoxAnswer) {
    assert!(front.dispatch(ScreenAction::BoxAnswer {
        role: role.into(),
        answer,
        text: None
    }));
    clock.run(front);
}

fn result(action: SocialAction, code: SocialCode, amount: Option<u64>) -> Reply {
    Reply::SocialResult {
        action,
        code,
        amount,
        name: None,
        ids: vec![],
        detail: None,
    }
}

#[test]
fn t_csc_01_remapped_controls_and_result_rows() {
    let script = WorldScript::new(OWN)
        .at(5, result(SocialAction::ClanDuty, SocialCode::Limit, None))
        .at(15, result(SocialAction::ClanDuty, SocialCode::Limit, Some(0)))
        .at(
            25,
            Reply::SocialResult {
                action: SocialAction::ClanDuty,
                code: SocialCode::Limit,
                amount: Some(1),
                name: None,
                ids: vec![],
                detail: Some(cs_client::session::messages::ItemDetail {
                    text: "clan_test.detail".parse().unwrap(),
                    args: vec!["override".into()],
                }),
            },
        );
    let (mut front, mut clock, _) = movement_session_from(script, &layout_source(SOCIAL), tables);
    assert_eq!(ui_node(&front, "clan", "btn_clan_refresh").control_id, "refresh");
    assert_eq!(ui_node(&front, "clan", "Text_ClansName").control_id, "clan_label");
    run_until(&mut front, &mut clock, |front| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Detail override")
    });
    let lines = front.hud().unwrap().lines();
    for expected in ["[] []", "[0] []", "Detail override"] {
        assert!(
            lines
                .iter()
                .any(|line| line.text == expected && line.colour == 0xff112233),
            "{lines:?}"
        );
    }

    for social in ["[clans]\nlist_rows=257", "[clans]\nunknown_setting=3"] {
        let source = layout_source(social);
        assert!(
            cs_profile::Profile::load(
                &source,
                &cs_profile::engine::profile_schema().unwrap(),
                &engine_tables().unwrap()
            )
            .is_err()
        );
    }
}

#[test]
fn t_csc_023_refresh_clears_all_member_columns_until_the_reply() {
    let profile = SOCIAL.replace(
        "[clans]",
        "[clans]
refresh_clears='clan_test.offline'
list_interval=0",
    );
    let member = |name: &str| ClanMember {
        name: name.into(),
        duty: 1,
        level: 18,
        class: 1,
        online: true,
        last_online: None,
        note: String::new(),
    };
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 0, false, ""))
        .on_send(
            Request::ClanMembersRequest {},
            [(
                0,
                Reply::ClanMembers {
                    max: 20,
                    members: vec![member("Before")],
                },
            )],
        )
        .on_send(
            Request::ClanMembersRequest {},
            [(
                20,
                Reply::ClanMembers {
                    max: 20,
                    members: vec![member("After")],
                },
            )],
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &layout_source(&profile), tables);
    open_page(&mut front, &mut clock);
    run_until(&mut front, &mut clock, |front| {
        text(front, "clan", "Text_clan_MemberCount") == "1/20"
    });
    click(&mut front, &mut clock, "clan", "btn_clan_refresh");
    assert_eq!(
        requests(&recording),
        [Request::ClanMembersRequest {}, Request::ClanMembersRequest {}]
    );
    for column in [
        "List_clan_Grade",
        "List_clan_ChrID",
        "List_clan_Level",
        "List_clan_Job",
    ] {
        assert!(list(&front, "clan", column).rows().is_empty());
    }
    assert_eq!(text(&front, "clan", "Text_clan_MemberCount"), "Offline");
    run_until(&mut front, &mut clock, |front| {
        text(front, "clan", "Text_clan_MemberCount") == "1/20"
    });
    assert_eq!(list(&front, "clan", "List_clan_ChrID").rows()[0].text, "After");
}

#[test]
fn t_csc_03_pages_selection_shared_scroll_and_refresh_gate() {
    let members = (0..45)
        .map(|i| ClanMember {
            name: if i == 0 {
                "Test Player".into()
            } else {
                format!("Member{i:02}")
            },
            duty: 1,
            level: 23,
            class: 1,
            online: i != 1,
            last_online: None,
            note: String::new(),
        })
        .collect();
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 0, false, "Meeting"))
        .on_send(
            Request::ClanMembersRequest {},
            [(0, Reply::ClanMembers { max: 50, members })],
        )
        .at(
            115,
            Reply::ClanEvent {
                kind: ClanEventKind::Joined,
                name: Some("Scout".into()),
                other: Some("Harbor".into()),
                value: None,
            },
        )
        .on_send(
            Request::ClanMembersRequest {},
            [(
                0,
                Reply::ClanMembers {
                    max: 50,
                    members: vec![],
                },
            )],
        )
        .at(165, clan(1, 3, 0, false, ""));
    let (mut front, mut clock, recording) = movement_session_from(script, &layout_source(SOCIAL), tables);
    open_page(&mut front, &mut clock);
    run_until(&mut front, &mut clock, |front| {
        list(front, "clan", "List_clan_ChrID").rows().len() == 40
    });
    assert!(visible(&front, "status") && visible(&front, "clan"));
    assert_eq!(text(&front, "clan", "Text_ClansName"), "Harbor");
    assert_eq!(text(&front, "clan", "Text_ClansGrade"), "Grade 4");
    assert_eq!(text(&front, "clan", "Text_clan_MemberCount"), "45/50");
    assert_eq!(text(&front, "clan", "text_notice"), "Meeting");
    let names = list(&front, "clan", "List_clan_ChrID").rows();
    assert_eq!((&*names[0].text, names[0].colour), ("Test Player", 0xff00ff00));
    assert_eq!((&*names[1].text, names[1].colour), ("Member01", 0xff808080));
    assert_eq!(list(&front, "clan", "List_clan_Grade").rows()[1].text, "Offline");
    assert_eq!(list(&front, "clan", "List_clan_Level").rows()[1].text, "");
    click(&mut front, &mut clock, "clan", "List_clan_ChrID");
    assert!(ui_node(&front, "clan", "Btn_clan_Appoint").hidden);
    assert!(!ui_node(&front, "clan", "Btn_clan_transfer").hidden);
    assert_eq!(list(&front, "clan", "List_clan_Job").selected(), Some(0));
    let [l, t, _, _] = ui_node(&front, "clan", "List_clan_ChrID").rect;
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(l + 2),
        y: f64::from(t + 4),
    }));
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -2.0,
        source: cs_platform::input::WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_eq!(list(&front, "clan", "List_clan_Grade").first_row(), 2);
    assert_eq!(list(&front, "clan", "List_clan_Job").first_row(), 2);
    click(&mut front, &mut clock, "clan", "btn_clan_refresh");
    click(&mut front, &mut clock, "clan", "btn_clan_refresh");
    assert_eq!(requests(&recording), [Request::ClanMembersRequest {}]);
    run_until(&mut front, &mut clock, |front| {
        text(front, "clan", "Text_clan_MemberCount") == "0/50"
    });
    assert_eq!(list(&front, "clan", "List_clan_ChrID").selected(), None);
    assert!(ui_node(&front, "clan", "Btn_clan_transfer").hidden);
    assert_eq!(requests(&recording).len(), 2);
    run_until(&mut front, &mut clock, |front| visible(front, "clan_alt"));
    assert!(!visible(&front, "clan"));
    assert_eq!(text(&front, "clan_alt", "Text_ClansGrade"), "Grade 1");
    assert!(ui_node(&front, "status", "btn_clan_active").hidden);
    assert!(!ui_node(&front, "status", "btn_knights_active").hidden);
}

#[test]
fn t_csc_04_create_retry_invite_timeout_and_membership_commands() {
    let script = WorldScript::new(OWN)
        .at(0, Reply::ClanCreateOpen {})
        .on_send(
            Request::ClanCreate {
                name: "Harbor".into(),
            },
            [(0, result(SocialAction::ClanCreate, SocialCode::NameTaken, None))],
        )
        .on_send(
            Request::ClanCreate {
                name: "Beacon".into(),
            },
            [
                (0, clan(2, 2, 0, false, "Meeting")),
                (0, result(SocialAction::ClanCreate, SocialCode::Ok, Some(0))),
            ],
        )
        .on_send(
            Request::ClanNoticeSet {
                text: "A new notice".into(),
            },
            [(0, clan(2, 2, 0, false, "A new notice"))],
        )
        .on_send(
            Request::ClanNoticeSet { text: String::new() },
            [(0, clan(2, 2, 0, false, ""))],
        )
        .on_send(
            Request::ClanDisband {},
            [(
                0,
                Reply::ClanEvent {
                    kind: ClanEventKind::Disbanded,
                    name: None,
                    other: None,
                    value: None,
                },
            )],
        )
        .at(
            240,
            Reply::ClanInvited {
                invite: 9,
                clan: "Beacon".into(),
                inviter: "Lookout".into(),
            },
        )
        .at(
            242,
            Reply::ClanInvited {
                invite: 10,
                clan: "North".into(),
                inviter: "Scout".into(),
            },
        )
        .at(
            280,
            Reply::ClanInvited {
                invite: 11,
                clan: "South".into(),
                inviter: "Ranger".into(),
            },
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &layout_source(SOCIAL), tables);
    run_until(&mut front, &mut clock, |front| visible(front, "clan_name"));
    assert_eq!(text(&front, "clan_name", "Text_Message"), "Choose a clan name");
    type_text(&mut front, &mut clock, "A!");
    click(&mut front, &mut clock, "clan_name", "btn_yes");
    assert!(!visible(&front, "clan_name"));
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Invalid name A!")
    );
    command(&mut front, &mut clock, "/createclan");
    assert!(visible(&front, "clan_name"));
    type_text(&mut front, &mut clock, "Harbor");
    click(&mut front, &mut clock, "clan_name", "btn_yes");
    assert_eq!(
        box_text(&front, "clans.decision").as_deref(),
        Some("Create this clan for 75?")
    );
    assert!(requests(&recording).is_empty());
    answer(&mut front, &mut clock, "clans.decision", BoxAnswer::Yes);
    assert_eq!(text(&front, "clan_name", "Text_Message"), "Choose another name");
    assert_eq!(text(&front, "clan_name", "Edit_Clan"), "");
    type_text(&mut front, &mut clock, "Beacon");
    click(&mut front, &mut clock, "clan_name", "btn_yes");
    answer(&mut front, &mut clock, "clans.decision", BoxAnswer::Yes);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Paid 0")
    );
    command(&mut front, &mut clock, "/createclan");
    assert_eq!(
        box_text(&front, "clans.create.check").as_deref(),
        Some("Already joined")
    );
    answer(&mut front, &mut clock, "clans.create.check", BoxAnswer::Ok);
    command(&mut front, &mut clock, "/leaveclan");
    assert_eq!(
        box_text(&front, "clans.decision").as_deref(),
        Some("Leave as chief?")
    );
    answer(&mut front, &mut clock, "clans.decision", BoxAnswer::No);
    assert!(!requests(&recording).contains(&Request::ClanLeave {}));
    command(&mut front, &mut clock, "/leaveclan");
    answer(&mut front, &mut clock, "clans.decision", BoxAnswer::Yes);
    assert!(requests(&recording).contains(&Request::ClanLeave {}));
    open_page(&mut front, &mut clock);
    command(&mut front, &mut clock, "/clannotice A new notice");
    assert_eq!(text(&front, "clan", "text_notice"), "A new notice");
    command(&mut front, &mut clock, "/clannotice");
    assert_eq!(text(&front, "clan", "text_notice"), "");
    command(&mut front, &mut clock, "/disbandclan");
    assert_eq!(
        box_text(&front, "clans.decision").as_deref(),
        Some("Disband the clan?")
    );
    answer(&mut front, &mut clock, "clans.decision", BoxAnswer::Yes);
    assert!(requests(&recording).contains(&Request::ClanDisband {}));
    assert_eq!(text(&front, "clan", "Text_ClansName"), "");

    run_until(&mut front, &mut clock, |front| {
        box_text(front, "clans.invite").as_deref() == Some("Scout invites you to North")
    });
    for _ in 0..12 {
        clock.run(&mut front);
    }
    assert!(box_text(&front, "clans.invite").is_none());
    assert!(
        !requests(&recording)
            .iter()
            .any(|request| matches!(request, Request::ClanInviteAnswer { .. }))
    );
    run_until(&mut front, &mut clock, |front| {
        box_text(front, "clans.invite").is_some()
    });
    answer(&mut front, &mut clock, "clans.invite", BoxAnswer::Yes);
    assert!(requests(&recording).contains(&Request::ClanInviteAnswer {
        invite: 11,
        accept: true
    }));
}

#[test]
fn t_csc_05_donation_method_transfer_and_alliance_pages() {
    let points = |counter| Reply::ClanPoints {
        ok: true,
        counter,
        points: 123,
        method: ClanMethod::Free,
    };
    let candidates = |names: &[&str]| Reply::ClanTransferCandidates {
        names: names.iter().map(|name| (*name).into()).collect(),
    };
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 0, false, ""))
        .on_send(Request::ClanPointsRequest {}, [(0, points(1))])
        .at(50, points(75))
        .on_send(
            Request::ClanDonate { amount: 21 },
            [(0, result(SocialAction::ClanDonate, SocialCode::Ok, Some(21)))],
        )
        .on_send(
            Request::ClanDonationsRequest {},
            [(
                0,
                Reply::ClanDonations {
                    entries: vec![ClanDonation {
                        name: "Scout".into(),
                        donated: 21,
                    }],
                },
            )],
        )
        .on_send(Request::ClanPointsRequest {}, [(0, points(75))])
        .on_send(
            Request::ClanMethodSet {
                method: ClanMethod::Auto,
            },
            [(0, result(SocialAction::ClanMethod, SocialCode::Ok, None))],
        )
        .at(115, candidates(&[]))
        .at(135, candidates(&["Scout"]))
        .at(155, candidates(&["Scout", "Pilot"]))
        .at(175, candidates(&["Scout", "Pilot", "Lookout"]))
        .on_send(
            Request::AllianceListRequest {},
            [(
                0,
                Reply::AllianceList {
                    leader: 8,
                    clans: vec![AllianceClan {
                        clan: 8,
                        name: "Beacon".into(),
                        members: 9,
                        symbol: 1,
                        officers: vec![],
                    }],
                    notice: String::new(),
                },
            )],
        )
        .at(240, clan(2, 2, 8, false, ""))
        .at(
            270,
            Reply::AllianceInvited {
                invite: 4,
                clan: "North".into(),
                chief: "Scout".into(),
            },
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &layout_source(SOCIAL), tables);
    open_page(&mut front, &mut clock);
    click(&mut front, &mut clock, "clan", "btn_clan_point");
    assert_eq!(text(&front, "clan_points", "text_realm"), "1 / 123 / 12");
    type_text(&mut front, &mut clock, "21");
    click(&mut front, &mut clock, "clan_points", "btn_save");
    assert_eq!(
        box_text(&front, "clans.points.error").as_deref(),
        Some("Counter too low")
    );
    answer(&mut front, &mut clock, "clans.points.error", BoxAnswer::Ok);
    assert_eq!(text(&front, "clan_points", "edit_point"), "");

    run_until(&mut front, &mut clock, |front| {
        text(front, "clan_points", "text_realm") == "75 / 123 / 12"
    });
    click(&mut front, &mut clock, "clan_points", "edit_point");
    type_text(&mut front, &mut clock, "101");
    click(&mut front, &mut clock, "clan_points", "btn_save");
    assert_eq!(
        box_text(&front, "clans.points.error").as_deref(),
        Some("Donation too high")
    );
    answer(&mut front, &mut clock, "clans.points.error", BoxAnswer::Ok);
    click(&mut front, &mut clock, "clan_points", "edit_point");
    type_text(&mut front, &mut clock, "21");
    click(&mut front, &mut clock, "clan_points", "btn_save");
    assert_eq!(box_text(&front, "clans.donation").as_deref(), Some("Donate 21?"));
    answer(&mut front, &mut clock, "clans.donation", BoxAnswer::Yes);
    assert_eq!(box_text(&front, "clans.donation").as_deref(), Some("Confirm 21?"));
    assert!(!requests(&recording).contains(&Request::ClanDonate { amount: 21 }));
    answer(&mut front, &mut clock, "clans.donation", BoxAnswer::Yes);
    assert!(!visible(&front, "clan_points"));
    click(&mut front, &mut clock, "clan", "btn_clan_save");
    click(&mut front, &mut clock, "clan_points_menu", "btn_list");
    assert!(visible(&front, "clan_donations"));
    assert_eq!(
        list(&front, "clan_donations", "List_clan_Point").rows()[0].text,
        "21"
    );
    assert!(ui_node(&front, "clan_donations", "scrollbar_list").hidden);
    click(&mut front, &mut clock, "clan_donations", "btn_confirm");
    click(&mut front, &mut clock, "clan", "btn_clan_save");
    click(&mut front, &mut clock, "clan_points_menu", "btn_method");
    click(&mut front, &mut clock, "clan_points_method", "btn_autosave");
    click(&mut front, &mut clock, "clan_points_method", "btn_confirm");
    assert!(requests(&recording).contains(&Request::ClanMethodSet {
        method: ClanMethod::Auto
    }));
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "Automatic contributions")
    );

    run_until(&mut front, &mut clock, |front| {
        text(front, "clan_transfer", "text_info") == "No candidates"
    });
    assert!(ui_node(&front, "clan_transfer", "btn_confirm").disabled);
    for row in 0..3 {
        let id = format!("text_{row}");
        run_until(&mut front, &mut clock, |front| {
            !text(front, "clan_transfer", &id).is_empty()
        });
        assert_eq!(
            ui_node(&front, "clan_transfer", "btn_0").button_visual,
            cs_ui::tree::ButtonVisual::Pressed
        );
        if row < 2 {
            assert!(ui_node(&front, "clan_transfer", &format!("btn_{}", row + 1)).hidden);
        }
    }
    click(&mut front, &mut clock, "clan_transfer", "btn_2");
    click(&mut front, &mut clock, "clan_transfer", "btn_confirm");
    assert!(requests(&recording).contains(&Request::ClanTransfer {
        name: "Lookout".into()
    }));
    click(&mut front, &mut clock, "clan", "btn_union");
    assert!(visible(&front, "alliance_leader"));
    assert_eq!(text(&front, "alliance_leader", "text_membercount"), "Leading 1");
    assert!(ui_node(&front, "alliance_leader", "btn_knights_join").hidden);
    run_until(&mut front, &mut clock, |front| visible(front, "alliance_member"));
    assert!(!visible(&front, "alliance_leader"));
    click(&mut front, &mut clock, "alliance_member", "btn_knights_leave");
    answer(&mut front, &mut clock, "clans.decision", BoxAnswer::Yes);
    assert!(requests(&recording).contains(&Request::AllianceLeave {}));
    run_until(&mut front, &mut clock, |front| {
        box_text(front, "clans.alliance.invite").is_some()
    });
    answer(&mut front, &mut clock, "clans.alliance.invite", BoxAnswer::No);
    assert!(requests(&recording).contains(&Request::AllianceAnswer {
        invite: 4,
        accept: false
    }));
}

#[test]
fn t_csc_06_both_kinds_show_every_state_and_pending_can_withdraw() {
    let mut profile = SOCIAL.replace("[rankings]", "[clans.war]\nstates=[\n#states\n]\n[rankings]");
    let mut states = String::new();
    let mut script = WorldScript::new(OWN);
    let mut expected = Vec::new();
    for (kind, kind_name) in [(ClanWarKind::War, "war"), (ClanWarKind::Battle, "battle")] {
        for (state, state_name) in [
            (ClanWarPhase::Pending, "pending"),
            (ClanWarPhase::Begun, "begun"),
            (ClanWarPhase::Ended, "ended"),
            (ClanWarPhase::Withdrawn, "withdrawn"),
            (ClanWarPhase::Declined, "declined"),
            (ClanWarPhase::Record, "record"),
        ] {
            writeln!(
                states,
                "{{kind='{kind_name}',state='{state_name}',text='clan_test.war',show='line'}},"
            )
            .unwrap();
            let tick = 15 * (expected.len() as u32 + 1);
            let opponent = format!("{kind_name} {state_name}");
            script = script.at(
                tick,
                Reply::ClanWarState {
                    kind,
                    state,
                    opponent: 2,
                    opponent_name: opponent.clone(),
                    result: (state == ClanWarPhase::Ended).then_some(ClanWarResult::Won),
                    by_surrender: false,
                    wins: 8,
                    losses: 3,
                },
            );
            expected.push((kind, state, format!("Opponent {opponent} 8/3")));
        }
    }
    profile = profile.replace("#states", &states);
    let (mut front, mut clock, recording) = movement_session_from(script, &layout_source(&profile), tables);
    for (kind, state, expected) in expected {
        run_until(&mut front, &mut clock, |front| {
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == expected)
        });
        if (kind, state) == (ClanWarKind::War, ClanWarPhase::Pending) {
            assert_eq!(
                box_text(&front, "clans.war.waiting").as_deref(),
                Some("Waiting for war pending")
            );
            answer(&mut front, &mut clock, "clans.war.waiting", BoxAnswer::Cancel);
        } else if state == ClanWarPhase::Begun {
            assert!(box_text(&front, "clans.war.waiting").is_none());
        }
    }
    assert_eq!(requests(&recording), [Request::ClanWarWithdraw {}]);
}

#[test]
fn t_csc_06_battle_decline_and_checks_use_the_clan_actions() {
    let profile = SOCIAL.replace(
        "[rankings]",
        r#"
[clans.war]
colour=0xff102030
checks=[
    {kind='battle',fail_when='!me:in_clan & !clan_chief',text='clan_test.check'},
    {kind='surrender',fail_when='true',text='clan_test.surrender_check'},
]
[rankings]
"#,
    );
    let script = WorldScript::new(OWN).at(
        45,
        Reply::ClanWarChallenged {
            challenge: 17,
            kind: ClanWarKind::Battle,
            clan: "Northport".into(),
            chief: "Parker".into(),
        },
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &layout_source(&profile), tables);
    command(&mut front, &mut clock, "/battle Rowan");
    command(&mut front, &mut clock, "/surrender");
    assert!(requests(&recording).is_empty());
    for expected in ["Battle refused against Rowan", "Surrender refused"] {
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| { line.text == expected && line.colour == 0xff102030 })
        );
    }
    run_until(&mut front, &mut clock, |front| {
        box_text(front, "clans.war.challenge").is_some()
    });
    assert_eq!(
        box_text(&front, "clans.war.challenge").as_deref(),
        Some("Fight Parker of Northport in a battle?")
    );
    answer(&mut front, &mut clock, "clans.war.challenge", BoxAnswer::No);
    assert_eq!(
        requests(&recording),
        [Request::ClanWarAnswer {
            challenge: 17,
            accept: false
        }]
    );
}

/// CSC-056 (Q-2505): with `clans.war.own_answer_text` false, the `withdrawn` that follows the player's own Cancel
/// and the `declined` that follows its own No show no row; the other clan's refusal, and a `declined` that comes
/// without an own answer (the time to answer ran out), show theirs as before. True, the default, shows all four.
#[test]
fn csc_056_q_2505_own_answer_text_quiets_only_the_players_own_refusal() {
    use cs_client::session::messages::ClientMessage as World;
    let state = |state, opponent: &str| Reply::ClanWarState {
        kind: ClanWarKind::War,
        state,
        opponent: 2,
        opponent_name: opponent.into(),
        result: None,
        by_surrender: false,
        wins: 0,
        losses: 0,
    };
    let challenged = |challenge, clan: &str| Reply::ClanWarChallenged {
        challenge,
        kind: ClanWarKind::War,
        clan: clan.into(),
        chief: "Parker".into(),
    };
    for own_answer_text in [true, false] {
        let profile = SOCIAL.replace(
            "[rankings]",
            &format!(
                "[clans.war]\nown_answer_text={own_answer_text}\nstates=[\n\
                 {{kind='war',state='withdrawn',text='clan_test.war',show='line'}},\n\
                 {{kind='war',state='declined',text='clan_test.war',show='line'}},\n]\n[rankings]"
            ),
        );
        let trigger =
            |script: WorldScript, action, reply| script.on_send(World::Emote { action }, [(0, reply)]);
        let script = WorldScript::new(OWN)
            .on_send(
                Request::ClanWarWithdraw {},
                [(0, state(ClanWarPhase::Withdrawn, "Withdrew"))],
            )
            .on_send(
                Request::ClanWarAnswer {
                    challenge: 17,
                    accept: false,
                },
                [(0, state(ClanWarPhase::Declined, "Refused"))],
            );
        let script = trigger(script, 1, state(ClanWarPhase::Pending, "Withdrew"));
        let script = trigger(script, 2, challenged(17, "Refused"));
        let script = trigger(script, 3, state(ClanWarPhase::Pending, "Other"));
        let script = trigger(script, 4, state(ClanWarPhase::Declined, "Other"));
        let script = trigger(script, 5, challenged(18, "Late"));
        let script = trigger(script, 6, state(ClanWarPhase::Declined, "Late"));
        let (mut front, mut clock, recording) =
            movement_session_from(script, &layout_source(&profile), tables);
        let inject = |front: &mut FrontRuntime, clock: &mut FrameLoop, action| {
            front.send_world(World::Emote { action }).unwrap();
            clock.run(front);
        };
        let shown = |front: &FrontRuntime, clan: &str| {
            let text = format!("Opponent {clan} 0/0");
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .filter(|line| line.text == text)
                .count()
        };
        let own = usize::from(own_answer_text);

        // The challenging clan withdraws: the player's own Cancel.
        inject(&mut front, &mut clock, 1);
        assert_eq!(
            box_text(&front, "clans.war.waiting").as_deref(),
            Some("Waiting for Withdrew")
        );
        answer(&mut front, &mut clock, "clans.war.waiting", BoxAnswer::Cancel);
        clock.run(&mut front);
        assert_eq!(
            shown(&front, "Withdrew"),
            own,
            "{own_answer_text}: withdrawing challenger"
        );
        assert!(box_text(&front, "clans.war.waiting").is_none());
        // The challenged clan refuses: the player's own No.
        inject(&mut front, &mut clock, 2);
        assert!(box_text(&front, "clans.war.challenge").is_some());
        answer(&mut front, &mut clock, "clans.war.challenge", BoxAnswer::No);
        clock.run(&mut front);
        assert_eq!(shown(&front, "Refused"), own, "{own_answer_text}: refuser");
        assert!(box_text(&front, "clans.war.challenge").is_none());
        // The other clan refuses this player's challenge.
        inject(&mut front, &mut clock, 3);
        inject(&mut front, &mut clock, 4);
        assert_eq!(
            shown(&front, "Other"),
            1,
            "{own_answer_text}: the other clan's refusal"
        );
        assert!(box_text(&front, "clans.war.waiting").is_none());
        // The time to answer runs out without an answer of the player's own.
        inject(&mut front, &mut clock, 5);
        assert!(box_text(&front, "clans.war.challenge").is_some());
        inject(&mut front, &mut clock, 6);
        assert_eq!(shown(&front, "Late"), 1, "{own_answer_text}: timeout");
        assert!(box_text(&front, "clans.war.challenge").is_none());
        assert_eq!(
            requests(&recording),
            [
                Request::ClanWarWithdraw {},
                Request::ClanWarAnswer {
                    challenge: 17,
                    accept: false
                }
            ]
        );
    }
}

fn tag(duty: u8, tier: u8, cloak: u16, colour: u32) -> SocialTag {
    SocialTag {
        clan: Some(SocialClan {
            id: 42,
            name: "Beacon".into(),
            duty,
            tier,
            grade: 2,
            alliance: 0,
            symbol: 1,
            cloak,
            cloak_colour: colour,
            place: None,
        }),
        mark: 9,
        room: None,
    }
}

fn player(nation: u8, social: SocialTag, standing: Option<u16>) -> Reply {
    Reply::EntitySpawn {
        id: OTHER,
        kind: cs_client::session::messages::EntityKind::Player,
        template: 0,
        name: "Scout".into(),
        position: [0.0, 0.0, 4.0],
        heading: 0.0,
        nation,
        level: 7,
        hp_pct: 100,
        state: 0,
        appearance: vec![],
        equipment: vec![],
        zone_object: None,
        form: None,
        player: Some(cs_client::session::messages::SpawnPlayer { race: 1, class: 1 }),
        wear: None,
        social: Some(social),
        standing: standing.map(|title| cs_client::session::messages::Standing { title, flags: 0 }),
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    }
}

fn plate_view() -> cs_render::hud::world_text::View {
    use cs_platform::window::PixelSize;
    use cs_render::{
        hud::world_text::View,
        shading::{Camera, Vec3},
    };
    let eye = Vec3::new(0.0, 1.0, 0.0);
    View::new(
        Camera::perspective(eye, eye + Vec3::Z, Vec3::Y, 1.0, 4.0 / 3.0, 0.1, 100.0).unwrap(),
        PixelSize {
            width: 800,
            height: 600,
        },
    )
}

fn other_plate(front: &mut FrontRuntime) -> Option<cs_render::hud::world_text::Label> {
    front
        .world_labels(plate_view(), |_| None)
        .into_iter()
        .find(|plate| plate.entity == OTHER)
}

#[test]
fn t_hud_077_clan_line_follows_the_symbol_requirement_and_minimum_tier() {
    for (require_symbol, min_grade, tier, symbol, visible) in [
        (true, 2, 2, 0, false),
        (true, 2, 2, 1, true),
        (false, 2, 1, 1, false),
        (false, 1, 1, 0, true),
    ] {
        let profile = SOCIAL.replace(
            "[clans]",
            &format!(
                "[clans]
line_needs_symbol={require_symbol}"
            ),
        );
        let mut source = layout_source(&profile);
        let path = cs_profile::engine::hud::FILE;
        let values = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
        source.insert(
            path,
            format!(
                "plate.clan_min_grade={min_grade}
{}",
                String::from_utf8(values).unwrap()
            ),
        );
        let mut social = tag(2, tier, 0, 0);
        social.clan.as_mut().unwrap().symbol = symbol;
        let script = WorldScript::new(OWN).at(0, player(1, social, None));
        let (mut front, _, _) = movement_session_from(script, &source, tables);
        assert_eq!(
            other_plate(&mut front)
                .unwrap()
                .lines
                .iter()
                .any(|line| line.text == "Beacon"),
            visible
        );
    }
}

#[test]
fn t_hud_078_other_nation_in_hidden_social_zone_keeps_name_and_balloon() {
    use cs_client::session::messages::{ChatChannel, ChatSender};
    let mut source = layout_source(SOCIAL);
    let path = cs_profile::engine::hud::FILE;
    let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(
        path,
        format!(
            "plate.hide_social_zones=[14]
chat.channels=[{{ name='say', receive=['say'], send='say', balloon=true }}]
{values}"
        ),
    );
    let balloon = cs_client::session::messages::ClientMessage::Emote { action: 21 };
    let gm = cs_client::session::messages::ClientMessage::Emote { action: 22 };
    let script = WorldScript::new(OWN)
        .at(0, player(2, tag(1, 2, 0, 0), None))
        .on_send(
            balloon.clone(),
            [(
                0,
                Reply::ChatReceive {
                    channel: ChatChannel::Say,
                    from_id: Some(OTHER),
                    from: "Scout".into(),
                    text: "Hello".into(),
                    sender: Some(ChatSender { nation: 2, gm: false }),
                    to: None,
                },
            )],
        )
        .on_send(
            gm.clone(),
            [(
                0,
                Reply::EntityState {
                    id: OTHER,
                    hp_pct: 100,
                    state: state_bits::GM,
                },
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, tables);
    let read = |front: &mut FrontRuntime| other_plate(front).unwrap();
    front.send_world(balloon).unwrap();
    run_until(&mut front, &mut clock, |front| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text.contains("Hello"))
    });
    let hidden = read(&mut front);
    assert!(hidden.name_symbols.is_empty());
    assert_eq!(hidden.name_decoration, None);
    assert_eq!(hidden.lines.len(), 2);
    assert!(hidden.lines[0].text.contains("Hello"));
    assert_eq!(hidden.lines[1].text, "Scout");
    front.send_world(gm).unwrap();
    run_until(&mut front, &mut clock, |front| {
        front.world_entities().unwrap().get(OTHER).unwrap().state & state_bits::GM != 0
    });
    let gm = read(&mut front);
    assert!(!gm.name_symbols.is_empty());
    assert!(gm.name_decoration.is_some());
    assert!(gm.lines.iter().any(|line| line.text == "Beacon"));
}

// T-HUD-22 (HUD-077, HUD-078): `clan_duty:100` boxes the name and `clan_duty:1` underlines it; other duties do
// neither. A member of the player's own clan has its clan line in 0xff00ff00.
#[test]
fn t_hud_22_duty_marks_decorate_the_name_and_own_clan_lines_are_green() {
    use cs_render::hud::world_text::NameDecoration;

    for (duty, decoration) in [
        (100, Some(NameDecoration::Box)),
        (1, Some(NameDecoration::Underline)),
        (2, None),
    ] {
        let script = WorldScript::new(OWN).at(0, player(1, tag(duty, 2, 0, 0), None));
        let (mut front, _, _) = movement_session_from(script, &layout_source(SOCIAL), tables);
        let plate = other_plate(&mut front).unwrap();
        let name = plate.lines.iter().position(|line| line.text == "Scout").unwrap();
        assert_eq!(
            plate.name_decoration,
            decoration.map(|decoration| (name, decoration)),
            "duty {duty}"
        );
    }
    let mut member = tag(2, 2, 0, 0);
    member.clan.as_mut().unwrap().id = 7;
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 0, false, ""))
        .at(0, player(1, member, None));
    let (mut front, _, _) = movement_session_from(script, &layout_source(SOCIAL), tables);
    let plate = other_plate(&mut front).unwrap();
    assert_eq!(
        plate
            .lines
            .iter()
            .find(|line| line.text == "Beacon")
            .map(|line| line.colour),
        Some(0xff00_ff00)
    );
}

#[test]
fn t_csc_012_title_symbol_fills_only_the_available_rank_mark_position() {
    let profile = SOCIAL.replace(
        "[clans]",
        "[clans]
title_symbols=[{title=7,texture='ui/clans/title.png'}]",
    );
    let source = layout_source(&profile);
    for (rank, duty, expected) in [
        (0, 2, "ui/clans/title.png"),
        (9, 2, "ui/clans/rank.png"),
        (9, 3, "ui/clans/duty.png"),
    ] {
        let mut tag = tag(duty, 2, 0, 0);
        tag.mark = rank;
        let spawn = player(1, tag, Some(7));
        let (mut front, _, _) = movement_session_from(WorldScript::new(OWN).at(0, spawn), &source, tables);
        let plate = other_plate(&mut front).unwrap();
        assert_eq!(plate.name_symbols.last().unwrap().asset, expected);
        assert_eq!(plate.name_symbols.len(), if duty == 3 { 1 } else { 2 });
    }
}

#[test]
fn t_hud_078_party_leader_symbol_comes_from_the_profile() {
    let mut source = layout_source(SOCIAL);
    let manifest = String::from_utf8(
        source
            .read(cs_profile::MANIFEST_ID, cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    source.insert(
        cs_profile::MANIFEST_ID,
        manifest.replace("'social'", "'social','quests_party_ui'"),
    );
    source.insert(
        "profile/ui/quests_party.toml",
        "[nqp.party]
leader_symbol='ui/clans/leader.png'",
    );
    let mut leader = player(1, tag(3, 2, 0, 0), Some(7));
    if let Reply::EntitySpawn { state, .. } = &mut leader {
        *state = state_bits::IN_PARTY | state_bits::PARTY_LEADER;
    }
    let (mut front, _, _) = movement_session_from(WorldScript::new(OWN).at(0, leader), &source, tables);
    let label = other_plate(&mut front).unwrap();
    assert_eq!(label.name_symbols.len(), 1);
    assert_eq!(label.name_symbols[0].asset, "ui/clans/leader.png");
}

#[test]
fn t_hud_079_only_own_clan_and_battle_opponents_bypass_loading_distance() {
    let far = |id, clan_id| {
        let mut tag = tag(2, 2, 0, 0);
        let clan = tag.clan.as_mut().unwrap();
        clan.id = clan_id;
        clan.alliance = 7;
        let mut spawn = player(1, tag, None);
        if let Reply::EntitySpawn {
            id: entity, position, ..
        } = &mut spawn
        {
            *entity = id;
            *position = [0.0, 0.0, 25.0];
        }
        spawn
    };
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 7, false, ""))
        .at(0, far(OTHER, 52))
        .at(0, far(OTHER + 1, 53))
        .at(0, far(OTHER + 2, 7))
        .at(
            0,
            Reply::ClanRelations {
                relations: vec![ClanRelation {
                    clan: 52,
                    kind: ClanRelationKind::Battle,
                }],
            },
        );
    let (mut front, _, _) = movement_session_from(script, &layout_source(SOCIAL), tables);
    let plates = front.world_labels(plate_view(), |_| None);
    assert!(plates.iter().any(|plate| plate.entity == OTHER));
    assert!(!plates.iter().any(|plate| plate.entity == OTHER + 1));
    assert!(
        plates.iter().any(
            |plate| plate.entity == OTHER + 2 && plate.lines.iter().any(|line| line.colour == 0xff00ff00)
        )
    );
}

#[test]
fn t_csc_02_tag_and_relation_updates_rebuild_plate_line_and_icons() {
    let social = SOCIAL.to_owned();
    let source = layout_source(&social);
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 0, false, ""))
        .at(0, player(1, tag(1, 2, 0, 0), None))
        .at(
            30,
            Reply::ClanRelations {
                relations: vec![ClanRelation {
                    clan: 42,
                    kind: ClanRelationKind::Battle,
                }],
            },
        )
        .at(
            45,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(3, 2, 6, 0),
            },
        )
        .at(
            65,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(1, 1, 0, 0),
            },
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, tables);
    let view = plate_view();
    let read = |front: &mut FrontRuntime| {
        front
            .world_labels(view, |_| None)
            .into_iter()
            .find(|plate| plate.entity == OTHER)
            .unwrap()
    };
    let initial = read(&mut front);
    assert_eq!(
        initial
            .lines
            .iter()
            .find(|line| line.text == "Beacon")
            .unwrap()
            .colour,
        0xffff0000
    );
    assert_eq!(
        initial
            .name_symbols
            .iter()
            .map(|symbol| (symbol.asset.as_str(), symbol.offset, symbol.size))
            .collect::<Vec<_>>(),
        [
            ("ui/clans/crest.png", 10.0, Some([18.0, 14.0])),
            ("ui/clans/rank.png", 27.0, Some([18.0, 14.0])),
        ]
    );
    fn advance_to(front: &mut FrontRuntime, clock: &mut FrameLoop, read: impl Fn(&mut FrontRuntime) -> bool) {
        for _ in 0..120 {
            if read(front) {
                return;
            }
            clock.run(front);
        }
        assert!(read(front));
    }
    advance_to(&mut front, &mut clock, |front| {
        read(front)
            .lines
            .iter()
            .any(|line| line.text == "Beacon" && line.colour == 0xffff00ff)
    });
    advance_to(&mut front, &mut clock, |front| {
        front
            .world_entities()
            .unwrap()
            .get(OTHER)
            .unwrap()
            .social
            .as_ref()
            .unwrap()
            .clan
            .as_ref()
            .unwrap()
            .duty
            == 3
    });
    assert_eq!(read(&mut front).name_symbols[0].asset, "ui/clans/duty.png");
    assert_eq!(read(&mut front).name_symbols.len(), 1);
    advance_to(&mut front, &mut clock, |front| {
        front
            .world_entities()
            .unwrap()
            .get(OTHER)
            .unwrap()
            .social
            .as_ref()
            .unwrap()
            .clan
            .as_ref()
            .unwrap()
            .tier
            == 1
    });
    let changed = read(&mut front);
    assert!(!changed.lines.iter().any(|line| line.text == "Beacon"));
    assert_eq!(changed.name_symbols[0].offset, 10.0);
}

#[test]
fn t_csc_16_cloak_override_redresses_for_colour_hidden_zone_title_and_form() {
    let script = WorldScript::new(OWN)
        .at(0, player(2, tag(1, 2, 6, 0x306090), None))
        .at(
            85,
            Reply::EntityState {
                id: OTHER,
                hp_pct: 100,
                state: state_bits::GM,
            },
        )
        .at(
            105,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(1, 2, 6, 0),
            },
        )
        .at(
            125,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(1, 2, 61, 0),
            },
        )
        .at(
            145,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(1, 2, 6, 0),
            },
        )
        .at(
            165,
            Reply::EntityLooks {
                id: OTHER,
                appearance: vec![],
                equipment: vec![],
                form: 1,
                wear: None,
            },
        );
    let (mut front, mut clock, _) = movement_session_from(script, &layout_source(SOCIAL), tables);
    fn entity(front: &FrontRuntime) -> &cs_world::entities::Entity {
        front.world_entities().unwrap().get(OTHER).unwrap()
    }
    assert!(entity(&front).back_override.is_none());
    run_until(&mut front, &mut clock, |front| {
        entity(front).back_override.is_some()
    });
    let dressed = entity(&front);
    let revision = dressed.looks_revision;
    let cloak = dressed.back_override.as_ref().unwrap();
    assert_eq!(cloak.model, 501);
    assert_eq!(cloak.material.base.as_deref(), Some("ui/clans/cloth.png"));
    assert_eq!(cloak.material.blend.as_deref(), Some("ui/clans/overlay.png"));
    assert_eq!(
        cloak.material.diffuse(),
        [48.0 / 255.0, 96.0 / 255.0, 144.0 / 255.0]
    );
    assert_eq!(cloak.material.emblem.as_deref(), Some("@social-symbol-42"));
    assert_eq!(front.clan_cloak_grade(6).as_deref(), Some("Grade 4"));
    assert_eq!(front.clan_cloak_grade(7).as_deref(), Some("Grade 2"));
    assert!(front.clan_cloak_grade(61).is_none());
    run_until(&mut front, &mut clock, |front| {
        entity(front)
            .back_override
            .as_ref()
            .is_some_and(|cloak| cloak.material.colour == 0)
    });
    assert!(entity(&front).looks_revision > revision);
    run_until(&mut front, &mut clock, |front| {
        entity(front).back_override.is_none()
    });
    run_until(&mut front, &mut clock, |front| {
        entity(front).back_override.is_some()
    });
    run_until(&mut front, &mut clock, |front| {
        entity(front).outfit.form == Some(1)
    });
    assert!(entity(&front).back_override.is_none());

    let script = WorldScript::new(OWN).at(
        0,
        player(
            1,
            SocialTag {
                clan: None,
                mark: 0,
                room: None,
            },
            Some(8),
        ),
    );
    let script = script.at(
        70,
        Reply::EntityStanding {
            id: OTHER,
            standing: cs_client::session::messages::Standing { title: 0, flags: 0 },
        },
    );
    let (mut front, mut clock, _) = movement_session_from(script, &layout_source(SOCIAL), tables);
    let title_cloak = entity(&front).back_override.as_ref().unwrap();
    assert_eq!((title_cloak.model, title_cloak.material.colour), (502, 0));
    run_until(&mut front, &mut clock, |front| {
        entity(front).back_override.is_none()
    });
}

#[test]
fn t_csc_16_back_override_resolves_the_body_and_preserves_the_worn_plug_when_configured() {
    use cs_formats::character::{
        Skeleton,
        descriptor::Character,
        skeleton::{Joint, JointTransform},
    };
    use cs_world::{
        items::{
            ItemAudience, ItemCatalog, ItemProfile,
            outfit::{BackOverride, CloakMaterial},
        },
        looks::{Appearance, LookSource, LooksTable},
    };

    let engine = engine_tables().unwrap();
    let mut source = layout_source(SOCIAL);
    let put = |source: &mut MemorySource, name: &str, rows: &str| {
        let table = source::compile_with_schema(
            engine.get(name).unwrap(),
            &format!("tables/{name}.toml"),
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        source.insert(format!("tables/{name}.cstbl"), table.bytes);
    };
    put(
        &mut source,
        "looks",
        r#"
[[row]]
id=1
character="looks/test.cschr"
body=1
joint_back=0
[[row]]
id=2
character="looks/test.cschr"
body=2
joint_back=0
[[row]]
id=3
character="looks/test.cschr"
body=3
joint_back=0
"#,
    );
    put(
        &mut source,
        "equipment_slots",
        r#"
[[row]]
id=1
key="back"
role="back"
"#,
    );
    put(
        &mut source,
        "items",
        r#"
[[row]]
id=810
name="clan_test.duty"
category="armour"
model=10
slots=[1]
"#,
    );
    put(
        &mut source,
        "item_looks",
        r#"
[[row]]
id=1
model=10
body=0
plug="looks/worn.csplug"
[[row]]
id=2
model=501
body=1
plug="looks/first.csplug"
[[row]]
id=3
model=501
body=2
plug="looks/second.csplug"
[[row]]
id=4
model=502
body=1
plug="looks/title.csplug"
"#,
    );
    let profile =
        ItemProfile::load(&source, &cs_profile::engine::profile_schema().unwrap(), &engine).unwrap();
    let looks = LooksTable::open_from(profile.profile().tables(), &source).unwrap();
    let catalog = ItemCatalog::open(profile, &source, ItemAudience::Client).unwrap();
    let skeleton = Skeleton::new(vec![Joint {
        name: Some("root".into()),
        parent: None,
        rest: JointTransform::IDENTITY,
        scale_in_parent_space: false,
        inverse_bind: [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
    }])
    .unwrap();
    let descriptor = Character::new("looks/test.csskel", "looks/test.cstml", "looks/test.csclips");
    let material = CloakMaterial {
        base: None,
        blend: None,
        emblem: None,
        colour: 0x112233,
    };
    let dress = |body, model, replace_worn| {
        looks
            .dress_with_back(
                &catalog,
                LookSource::Player {
                    race_class_look: Some(body),
                    appearance: Appearance::default(),
                    form: None,
                },
                &[(1, 810)],
                &descriptor,
                &skeleton,
                Some(&BackOverride {
                    model,
                    replace_worn,
                    material: material.clone(),
                }),
            )
            .unwrap()
    };
    for (body, model, replace, plug, tinted) in [
        (1, 501, true, "looks/first.csplug", true),
        (2, 501, true, "looks/second.csplug", true),
        (3, 501, true, "looks/worn.csplug", false),
        (1, 501, false, "looks/worn.csplug", false),
        (1, 502, true, "looks/title.csplug", true),
    ] {
        let outfit = dress(body, model, replace);
        let back = &outfit.plugs["back"];
        assert_eq!(back.asset, plug);
        assert_eq!(back.cloak.as_ref(), tinted.then_some(&material));
    }
}

#[test]
fn t_csc_01_missing_affirmative_control_leaves_creation_inert() {
    let mut source = layout_source(SOCIAL);
    let bytes = source
        .read("ui/message.cslayout", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut message_box = layout::read(&bytes).unwrap();
    message_box.root.children.retain(|child| child.id != "yes");
    source.insert("ui/message.cslayout", layout::write(&message_box).unwrap());

    let script = WorldScript::new(OWN).at(0, Reply::ClanCreateOpen {});
    let (mut front, mut clock, recording) = movement_session_from(script, &source, tables);
    run_until(&mut front, &mut clock, |front| visible(front, "clan_name"));
    type_text(&mut front, &mut clock, "Harbor");
    click(&mut front, &mut clock, "clan_name", "btn_yes");
    assert!(!visible(&front, "clan_name"));
    assert!(!front.dispatch(ScreenAction::BoxAnswer {
        role: "clans.decision".into(),
        answer: BoxAnswer::Yes,
        text: None,
    }));
    assert!(requests(&recording).is_empty());
}

#[test]
fn t_csc_04_event_kinds_route_the_current_wire_values() {
    let mut source = layout_source(SOCIAL);
    let id = "strings/en/clans.toml";
    let mut strings = String::from_utf8(source.read(id, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    let events = [
        (ClanEventKind::Online, "online"),
        (ClanEventKind::Offline, "offline"),
        (ClanEventKind::Joined, "joined"),
        (ClanEventKind::Left, "left"),
        (ClanEventKind::Removed, "removed"),
        (ClanEventKind::Duty, "duty"),
        (ClanEventKind::Chief, "chief"),
        (ClanEventKind::Disbanded, "disbanded"),
        (ClanEventKind::Notice, "notice"),
        (ClanEventKind::Tier, "tier"),
        (ClanEventKind::PointsUsed, "points_used"),
        (ClanEventKind::Symbol, "symbol"),
    ];
    let mut script = WorldScript::new(OWN).at(0, clan(2, 2, 0, false, ""));
    for (kind, name) in events {
        let key = format!("clans.event.{name}");
        strings = strings
            .lines()
            .filter(|line| !line.starts_with(&format!("{key:?}")))
            .collect::<Vec<_>>()
            .join("\n");
        writeln!(strings, "\n{key:?} = \"{name}:{{name}}/{{other}}/{{value}}\"").unwrap();
        script = script.at(
            8,
            Reply::ClanEvent {
                kind,
                name: Some("Scout".into()),
                other: None,
                value: Some(0),
            },
        );
    }
    script = script.at(8, clan(2, 2, 0, false, ""));
    source.insert(id, strings.into_bytes());
    let (mut front, mut clock, _) = movement_session_from(script, &source, tables);
    run_until(&mut front, &mut clock, |front| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "symbol:Scout//0")
    });
    let hud = front.hud().unwrap();
    for (_, name) in events {
        assert!(
            hud.lines()
                .iter()
                .any(|line| line.text == format!("{name}:Scout//0") && line.colour == 0xff00ff00)
        );
    }
}

#[test]
fn t_csc_02_plate_colour_rules_use_live_social_marks() {
    let mut source = layout_source(SOCIAL);
    let hud = source
        .read("profile/hud.toml", cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let rules = r#"
plate.player_colours = {default=0xffffffff, rules=[
    {when="own_clan",colour=0xff111111},
    {when="allied_clan",colour=0xff222222},
    {when="clan_duty:3",colour=0xff333333},
    {when="clan_war",colour=0xff444444},
    {when="friend",colour=0xff555555},
    {when="blocked",colour=0xff666666},
]}
"#;
    source.insert(
        "profile/hud.toml",
        format!("{rules}{}", String::from_utf8(hud).unwrap()).into_bytes(),
    );

    let mut allied = tag(1, 2, 0, 0);
    allied.clan.as_mut().unwrap().alliance = 8;
    let mut own = tag(1, 2, 0, 0);
    own.clan.as_mut().unwrap().id = 7;
    let script = WorldScript::new(OWN)
        .at(0, clan(2, 2, 8, true, ""))
        .at(0, player(1, allied.clone(), None))
        .at(
            80,
            Reply::EntitySocial {
                id: OTHER,
                social: own,
            },
        )
        .at(
            100,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(3, 2, 0, 0),
            },
        )
        .at(
            120,
            Reply::ClanRelations {
                relations: vec![ClanRelation {
                    clan: 42,
                    kind: ClanRelationKind::War,
                }],
            },
        )
        .at(
            140,
            Reply::FriendList {
                friends: vec![FriendEntry {
                    name: "sCoUt".into(),
                    online: true,
                    party: false,
                }],
            },
        )
        .at(
            160,
            Reply::BlockList {
                names: vec!["SCOUT".into()],
            },
        )
        .at(
            180,
            Reply::ClanRelations {
                relations: Vec::new(),
            },
        )
        .at(180, Reply::FriendList { friends: Vec::new() })
        .at(180, Reply::BlockList { names: Vec::new() })
        .at(
            180,
            Reply::EntitySocial {
                id: OTHER,
                social: tag(1, 2, 0, 0),
            },
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, tables);
    let mut colours = Vec::new();
    for _ in 0..140 {
        let labels = front.world_labels(plate_view(), |_| None);
        let name = labels
            .iter()
            .find(|label| label.entity == OTHER)
            .and_then(|label| label.lines.iter().find(|line| line.text == "Scout"))
            .unwrap();
        if colours.last() != Some(&name.colour) {
            colours.push(name.colour);
        }
        clock.run(&mut front);
    }
    assert_eq!(
        colours,
        [
            0xff222222, 0xff111111, 0xff333333, 0xff444444, 0xff555555, 0xff666666, 0xffffffff
        ]
    );
}

/// The clan fixture with chat rows like a converted package's: the clan (`own_clan`), alliance (`allied_clan`) and
/// chief (`clan_duty:100`) channels, each with a button in the chat window and a prefix.
fn clan_chat_source() -> MemorySource {
    let mut source = layout_source(SOCIAL);
    let path = cs_profile::engine::hud::FILE;
    let values = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(
        path,
        format!(
            "chat.channels=[
 {{ name='say', receive=['say'], send='say' }},
 {{ name='clan', receive=['clan'], send='clan', prefix='$', requires='own_clan', button='btn_clan_chat' }},
 {{ name='alliance', receive=['alliance'], send='alliance', prefix='#', requires='allied_clan', button='btn_ally_chat' }},
 {{ name='chief', receive=['command'], send='command', prefix='^', requires='clan_duty:100', button='btn_chief_chat' }},
 {{ name='system', route='info' }},
]
{values}"
        ),
    );
    let chat_layout = "ui/hud/chat.cslayout";
    let mut chat = layout::read(&source.read(chat_layout, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    chat.root.rect[3] += 30;
    for (i, id) in CLAN_CHAT_BUTTONS.iter().enumerate() {
        let left = chat.root.rect[0] + 70 * i as i32;
        chat.root.children.push(node(
            id,
            [left, 274, left + 60, 294],
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
            vec![],
        ));
    }
    source.insert(chat_layout, layout::write(&chat).unwrap());
    source
}

const CLAN_CHAT_BUTTONS: [&str; 3] = ["btn_clan_chat", "btn_ally_chat", "btn_chief_chat"];

fn backspace(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(KeyCode::Backspace),
            logical: LogicalKey::Named(NamedKey::Backspace),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

/// Types `value` as a chat line: Enter opens the entry, which holds the selected channel's prefix, a backspace takes
/// that (one byte) out, and Enter sends.
fn chat_line(front: &mut FrontRuntime, clock: &mut FrameLoop, value: &str) {
    enter(front, clock);
    backspace(front, clock);
    type_text(front, clock, value);
    enter(front, clock);
}

fn chat_sends(recording: &WorldRecording) -> Vec<(cs_client::session::messages::ChatChannel, String)> {
    recording
        .messages()
        .into_iter()
        .filter_map(|entry| match entry.message {
            cs_client::session::messages::ClientMessage::ChatSend { channel, text, .. } => {
                Some((channel, text))
            }
            _ => None,
        })
        .collect()
}

// HUD-100, HUD-115, CSC-010 (Q-2483): with the converted packages' rows, a line typed in the clan, alliance or
// chief channel after a click on its button (the entry's prefix taken out, so the selected channel sends it), and
// one typed with its prefix, each reaches the server as that channel's `ChatSend` while the channel's mark holds
// for the local player: `own_clan` in a clan, `allied_clan` in an alliance, `clan_duty:100` with that duty in the
// own record. Outside a clan none of the three sends, while a plain line still does.
#[test]
fn hud_115_q_2483_clan_alliance_and_chief_lines_are_sent_by_button_and_prefix() {
    use cs_client::session::messages::ChatChannel;

    let chief = || {
        let Reply::ClanInfo { clan, .. } = clan(2, 2, 3, true, "") else {
            unreachable!()
        };
        Reply::ClanInfo { duty: 100, clan }
    };
    let rows = [
        (ChatChannel::Clan, "$", "clan"),
        (ChatChannel::Alliance, "#", "alliance"),
        (ChatChannel::Command, "^", "chief"),
    ];
    for (record, sending) in [
        (None, &[][..]),
        (Some(clan(2, 2, 0, false, "")), &[ChatChannel::Clan][..]),
        (
            Some(chief()),
            &[ChatChannel::Clan, ChatChannel::Alliance, ChatChannel::Command][..],
        ),
    ] {
        let in_clan = record.is_some();
        let mut script = WorldScript::new(OWN);
        if let Some(record) = record {
            script = script.at(0, record);
        }
        let (mut front, mut clock, recording) = movement_session_from(script, &clan_chat_source(), tables);
        for _ in 0..3 {
            clock.run(&mut front);
        }
        chat_line(&mut front, &mut clock, "plain line");
        let mut expected = vec![(ChatChannel::Say, "plain line".to_owned())];
        for ((channel, prefix, name), button) in rows.into_iter().zip(CLAN_CHAT_BUTTONS) {
            click(&mut front, &mut clock, "chat", button);
            chat_line(&mut front, &mut clock, &format!("{name} by button"));
            chat_line(&mut front, &mut clock, &format!("{prefix}{name} by prefix"));
            if sending.contains(&channel) {
                expected.push((channel, format!("{name} by button")));
                expected.push((channel, format!("{name} by prefix")));
            }
        }
        assert_eq!(chat_sends(&recording), expected, "in a clan: {in_clan}");
    }
}

/// CSC-025 (Q-2425): [`layout_source`] with `clans.window` and its window `clan_window`: three member rows
/// `group_row{N}`, each its button `btn_select` and its texts `text_duty`, `text_character` and `text_level`.
fn clan_window_source() -> MemorySource {
    let mut social = String::from(SOCIAL);
    let mut children = String::new();
    for row in 0..3 {
        let top = 30 + row * 20;
        write!(
            social,
            "\n[[clans.window.rows]]\ngroup='group_row{row}'\nselect='group_row{row}/btn_select'\n\
             duty='group_row{row}/text_duty'\nname='group_row{row}/text_character'\nlevel='group_row{row}/text_level'\n"
        )
        .unwrap();
        write!(
            children,
            "[[root.children]]\nkind='window'\nid='group_row{row}'\nrect=[10,{top},300,{bottom}]\n\
             [[root.children.children]]\nkind='button'\nid='btn_select'\nrect=[0,0,290,20]\n\
             [[root.children.children]]\nkind='text'\nid='text_duty'\nrect=[0,0,60,20]\nfont={{role='ui',size=12}}\n\
             [[root.children.children]]\nkind='text'\nid='text_character'\nrect=[60,0,200,20]\nfont={{role='ui',size=12}}\n\
             [[root.children.children]]\nkind='text'\nid='text_level'\nrect=[200,0,290,20]\nfont={{role='ui',size=12}}\n",
            bottom = top + 20
        )
        .unwrap();
    }
    let mut source = layout_source(&social);
    source.insert(
        "ui/clans/clan_window.cslayout",
        format!(
            "format=1\ndesign_size=[800,600]\n[root]\nid='clan_window'\nkind='window'\nrect=[0,0,320,120]\n{children}"
        )
        .into_bytes(),
    );
    let mut registry: toml::Table = toml::from_str(
        std::str::from_utf8(
            &source
                .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    registry.insert(
        "clan_window".into(),
        toml::from_str::<toml::Table>(
            "layout='ui/clans/clan_window.cslayout'\nplace={anchor={edge='top-left',offset=[400,100]}}",
        )
        .unwrap()
        .into(),
    );
    source.insert(
        registry::ASSET_ID,
        toml::to_string(&registry).unwrap().into_bytes(),
    );
    source
}

/// CSC-025 (Q-2425), UIS-035A: with five members in three rows, the wheel over the rows scrolls them by one while
/// the clan window has the focus.
#[test]
fn csc_025_q2425_clan_window_rows_follow_the_wheel_while_the_window_has_the_focus() {
    let members = ["Aster", "Birch", "Cedar", "Dune", "Elm"]
        .map(|name| ClanMember {
            name: name.into(),
            duty: 1,
            level: 23,
            class: 1,
            online: true,
            last_online: None,
            note: String::new(),
        })
        .to_vec();
    let script = WorldScript::new(OWN).at(0, clan(2, 2, 0, false, "")).on_send(
        Request::ClanMembersRequest {},
        [(0, Reply::ClanMembers { max: 50, members })],
    );
    let (mut front, mut clock, _recording) = movement_session_from(script, &clan_window_source(), tables);
    clock.run(&mut front);
    open_page(&mut front, &mut clock);
    let names = |front: &FrontRuntime| {
        (0..3)
            .map(|row| text(front, "clan_window", &format!("group_row{row}/text_character")).to_owned())
            .collect::<Vec<_>>()
    };
    run_until(&mut front, &mut clock, |front| names(front)[0] == "Aster");
    assert!(visible(&front, "clan_window"));
    assert_eq!(names(&front), ["Aster", "Birch", "Cedar"]);
    let id = window(&front, "clan_window");
    front.ui.windows.focus(id);
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(id));
    let [l, t, r, b] = ui_node(&front, "clan_window", "group_row1/text_character").rect;
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }));
    front.queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: -1.0,
        source: cs_platform::input::WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(id));
    assert_eq!(names(&front), ["Birch", "Cedar", "Dune"]);
}

#[path = "m11_symbols_rankings.rs"]
mod symbols_rankings;
