//! World-session regressions for the NPC, quest and helper audit.

use super::*;

pub(super) fn audit_source(windows: &[(&str, &str)], nqp: &str) -> cs_profile::MemorySource {
    npc_source(windows)
        .with(cs_profile::MANIFEST_ID, "name='audit-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui','quests_party']")
        .with("profile/ui/quests_party.toml", nqp)
}

fn incoming(
    script: WorldScript,
    action: u16,
    messages: impl IntoIterator<Item = ServerMessage>,
) -> WorldScript {
    script.on_send(
        ClientMessage::Emote { action },
        messages.into_iter().map(|message| (0, message)),
    )
}

fn deliver(front: &mut crate::FrontRuntime, clock: &mut crate::FrameLoop, action: u16) {
    front.send_world(ClientMessage::Emote { action }).unwrap();
    clock.run(front);
    clock.run(front);
}

fn quest_popup(text: &str, token: u32) -> ServerMessage {
    ServerMessage::NpcDialog {
        npc: None,
        token,
        style: DialogStyle::Popup,
        window: None,
        title: None,
        text: id(text),
        args: vec![],
        portrait: 0,
        choices: vec![],
        quest: None,
        close_after: None,
        sound: None,
        fallback_title: None,
        pages: vec![],
    }
}

fn snapshot() -> ServerMessage {
    ServerMessage::QuestList {
        part: 0,
        parts: 1,
        records: vec![],
    }
}

const POPUP_LAYOUT: &str = "
[[root.children]]
kind='text'
id='txt_talk'
rect=[10,5,310,55]
font={role='ui',size=12}
colour=0xff123456
[[root.children]]
kind='text'
id='txt_talk_ext'
rect=[10,5,310,55]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_0'
rect=[10,60,100,80]
[[root.children]]
kind='button'
id='btn_1'
rect=[110,60,200,80]
";

#[test]
fn t_nqp_012_switch_result_uses_service_text_and_colour() {
    let source = audit_source(
        &[],
        "[nqp.object]\ntexts=[{service='switch',code='not_allowed',text='fixture.goal',colour=0xff468923}]",
    );
    let script = incoming(
        WorldScript::new(OWN),
        101,
        [
            ServerMessage::ObjectResult {
                event_id: 19,
                service: ObjectService::Switch,
                code: ObjectCode::NotAllowed,
            },
            ServerMessage::ObjectResult {
                event_id: 19,
                service: ObjectService::Bind,
                code: ObjectCode::NotAllowed,
            },
        ],
    );
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 101);
    assert_eq!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text == "Bring supplies" && line.colour == 0xff468923)
            .count(),
        1
    );
}

#[test]
fn t_nqp_027_npc_list_shows_the_quests_as_sent() {
    use cs_formats::table::{KeyRef, Lookup, Schema, Table, source};
    let mut layout = String::new();
    for index in 0..4 {
        writeln!(layout, "[[root.children]]\nkind='window'\nid='group_menu_{index}'\nrect=[10,{top},200,{bottom}]\n[[root.children.children]]\nkind='button'\nid='btn_{index}'\nrect=[0,0,160,24]\n[[root.children.children.children]]\nkind='text'\nid='label'\nrect=[0,0,160,24]\nfont={{role='ui',size=12}}",
        top=10+index*25, bottom=35+index*25).unwrap();
    }
    let source = audit_source(
        &[("npc_dialogue_menu", &layout)],
        "[nqp.quests]\nskip_single=false",
    )
    .with("profile/world/quests_party.toml", "[quests]\nnpc_list_done=false");
    let script = incoming(
        WorldScript::new(OWN).at(
            0,
            crate::target_spawn(12, cs_client::session::messages::EntityKind::Npc, 0.0, 2.0, 1, 0),
        ),
        102,
        [ServerMessage::NpcQuestList {
            npc: 12,
            title: None,
            text: id("fixture.greeting"),
            args: vec![],
            quests: (1..=5)
                .map(|quest| NpcQuest {
                    quest,
                    status: (quest == 5).then_some(QuestStatus::Done),
                })
                .collect(),
            more: false,
            extra: vec![],
            portrait: 0,
        }],
    );
    let (mut front, mut clock, recording) = crate::movement_session_from(script, &source, |content| {
        let schema = Schema::from_toml(
            r#"
column = [
    {name="id", type="u32", key=true},
    {name="title", type="text"},
    {name="list_order", type="u32"},
    {name="giver", type="list<record>", max_items=8, fields=[
        {name="template", type="u32"},
        {name="classes", type="list<u16>", max_items=64, default=[]},
        {name="nations", type="list<u8>", max_items=8, default=[]},
    ]},
]
"#,
        )
        .unwrap();
        let rows = br#"
[[row]]
id=1
title="fixture.title"
list_order=10
giver=[{template=7,classes=[1],nations=[1]}]
[[row]]
id=2
title="fixture.goal"
list_order=5
giver=[{template=7,classes=[8],nations=[1]}]
[[row]]
id=3
title="fixture.warp"
list_order=0
giver=[{template=7,classes=[1],nations=[2]}]
[[row]]
id=4
title="fixture.item"
list_order=9
giver=[{template=7,classes=[3],nations=[1]}]
[[row]]
id=5
title="fixture.kill"
list_order=0
giver=[{template=7}]
"#;
        let compiled = source::compile_with_schema(
            &schema,
            "tables/quests.toml",
            rows,
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        content
            .tables
            .insert("quests".into(), Table::from_bytes(&compiled.bytes).unwrap());
        crate::npc_templates(content);
        add_quest_table(
            content,
            "classes",
            "[[row]]\nid=1\nnation=1\nline=3\nname='fixture.title'\n[[row]]\nid=3\nnation=1\nline=3\nname='fixture.goal'",
        );
    });
    deliver(&mut front, &mut clock, 102);
    let window = front.ui.windows.named_window("npc_dialogue_menu").unwrap();
    let tree = &front.ui.windows.window(window).unwrap().tree;
    // NQP-027 (Q-2199): every listed quest is a choice, in the order received, whatever its giver entries
    // or list_order; only the done quest goes (quests.npc_list_done = false).
    for (row, label) in [
        ("group_menu_0", "Field work"),
        ("group_menu_1", "Bring supplies"),
        ("group_menu_2", "Practice field"),
        ("group_menu_3", "Supplies"),
    ] {
        let group = tree.find([row]).unwrap();
        let button = tree.node(group).unwrap().children()[0];
        let label_node = tree.node(button).unwrap().children()[0];
        assert_eq!(tree.node(label_node).unwrap().text.as_deref(), Some(label));
    }
    ui_click(&mut front, &mut clock, "npc_dialogue_menu", "btn_2");
    assert!(
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == M10::NpcQuestChoose { npc: 12, quest: 3 }.into())
    );
}

#[test]
fn t_nqp_03_dialogue_and_quest_list_title_order() {
    const TITLE_LAYOUT: &str = "
[[root.children]]
kind='text'
id='txt_title'
rect=[10,5,310,25]
font={role='ui',size=12}
";
    let mut spawn = crate::target_spawn(12, cs_client::session::messages::EntityKind::Npc, 0.0, 2.0, 1, 0);
    if let ServerMessage::EntitySpawn { name, .. } = &mut spawn {
        *name = "Guide".into();
    }
    for prefer_plate in [false, true] {
        let source = audit_source(
            &[
                ("npc_dialogue", TITLE_LAYOUT),
                ("npc_dialogue_menu", TITLE_LAYOUT),
            ],
            &format!("[nqp.dialogue]\nplate_title={prefer_plate}\nfit=false"),
        );
        let talk_title = if prefer_plate { "Guide" } else { "Field work" };
        let scenarios = [
            (DialogStyle::Talk, 12, true, true, "Bring supplies"),
            (DialogStyle::Talk, 12, false, true, talk_title),
            (DialogStyle::Talk, 13, false, true, "Field work"),
            (DialogStyle::Talk, 12, false, false, "Guide"),
            (DialogStyle::Talk, 13, false, false, ""),
            (DialogStyle::Menu, 12, true, true, "Bring supplies"),
            (DialogStyle::Menu, 12, false, true, "Field work"),
            (DialogStyle::Menu, 13, false, true, "Field work"),
            (DialogStyle::Menu, 12, false, false, "Guide"),
            (DialogStyle::Menu, 13, false, false, ""),
        ];
        let mut script = WorldScript::new(OWN).at(0, spawn.clone());
        for (index, &(style, npc, explicit, fallback, _)) in scenarios.iter().enumerate() {
            let action = 103 + index as u16;
            let mut dialogue = quest_popup("fixture.greeting", u32::from(action));
            if let ServerMessage::NpcDialog {
                npc: speaker,
                style: kind,
                title,
                fallback_title,
                ..
            } = &mut dialogue
            {
                *speaker = Some(npc);
                *kind = style;
                *title = explicit.then(|| id("fixture.goal"));
                *fallback_title = fallback.then(|| id("fixture.title"));
            }
            script = incoming(script, action, [dialogue]);
        }
        let lists = [
            (12, Some(id("fixture.title")), "Field work"),
            (13, Some(id("fixture.title")), "Field work"),
            (12, None, "Guide"),
            (13, None, ""),
        ];
        for (index, (npc, title, _)) in lists.iter().enumerate() {
            script = incoming(
                script,
                120 + index as u16,
                [ServerMessage::NpcQuestList {
                    npc: *npc,
                    title: title.clone(),
                    text: id("fixture.greeting"),
                    args: vec![],
                    quests: vec![],
                    more: false,
                    extra: vec![],
                    portrait: 0,
                }],
            );
        }
        let (mut front, mut clock, _) = crate::movement_session_from(script, &source, crate::npc_templates);
        for (index, (style, npc, explicit, fallback, expected)) in scenarios.into_iter().enumerate() {
            deliver(&mut front, &mut clock, 103 + index as u16);
            let window = if style == DialogStyle::Talk {
                "npc_dialogue"
            } else {
                "npc_dialogue_menu"
            };
            assert_eq!(
                text_control(&front, window, "txt_title"),
                expected,
                "{style:?}, npc {npc}, explicit {explicit}, fallback {fallback}, plate_title {prefer_plate}"
            );
        }
        for (index, (_, _, expected)) in lists.into_iter().enumerate() {
            deliver(&mut front, &mut clock, 120 + index as u16);
            assert_eq!(text_control(&front, "npc_dialogue_menu", "txt_title"), expected);
        }
    }
}

#[test]
fn t_nqp_05_viewer_and_reward_icons_draw_over_frames() {
    use cs_client::session::npc::{QuestRewardEntry, QuestRewardKind};
    use cs_ui::{
        draw::{UiDrawList, UiTexture},
        input::CursorPosition,
    };
    let mut viewer = String::new();
    for (index, top) in [(0, 35), (1, 100), (2, 165)] {
        writeln!(
            viewer,
            "
[[root.children]]
kind='window'
id='group_{index}'
rect=[10,{top},350,{bottom}]
[[root.children.children]]
kind='area'
id='area_needs_{index}'
rect=[0,0,40,40]
area_kind='group'
[[root.children.children]]
kind='area'
id='area_return_{index}'
rect=[220,0,260,40]
area_kind='group'
[[root.children.children]]
kind='button'
id='btn_needs_{index}'
rect=[0,0,40,40]
[[root.children.children.children]]
kind='image'
id='frame'
rect=[0,0,40,40]
texture='tex/fixture-frame-{index}.ktx2'
uv=[0,0,1,1]
[[root.children.children]]
kind='button'
id='btn_return_{index}'
mode='toggle'
rect=[220,0,260,40]
[[root.children.children.children]]
kind='image'
id='frame'
rect=[0,0,40,40]
texture='tex/fixture-reward-frame.ktx2'
uv=[0,0,1,1]
[[root.children.children]]
kind='text'
id='txt_needs_count_{index}'
rect=[0,0,40,40]
font={{role='ui',size=12}}
colour=0xff345678
[[root.children.children]]
kind='text'
id='txt_needs_first_{index}'
rect=[45,0,200,24]
font={{role='ui',size=12}}
[[root.children.children]]
kind='text'
id='txt_needs_second_{index}'
rect=[45,25,200,49]
font={{role='ui',size=12}}
[[root.children.children]]
kind='text'
id='txt_return_first_{index}'
rect=[265,0,340,24]
font={{role='ui',size=12}}
[[root.children.children]]
kind='text'
id='txt_return_second_{index}'
rect=[265,25,340,49]
font={{role='ui',size=12}}",
            bottom = top + 65
        )
        .unwrap();
    }
    viewer.push_str(
        "
[[root.children]]
kind='window'
id='group_bottom'
rect=[0,260,400,290]
[[root.children.children]]
kind='button'
id='btn_close'
rect=[0,0,50,25]
[[root.children]]
kind='image'
id='img_tag_1'
rect=[230,35,270,75]
texture='tex/fixture-tag.ktx2'
uv=[0,0,1,1]
",
    );
    let source = audit_source(
        &[
            ("quest_viewer", &viewer),
            (
                "quest_reward",
                "
[[root.children]]
kind='window'
id='group_0'
rect=[10,10,80,60]
[[root.children.children]]
kind='area'
id='area_0'
rect=[0,0,40,40]
area_kind='group'
[[root.children.children]]
kind='image'
id='frame'
rect=[0,0,40,40]
texture='tex/fixture-popup-frame.ktx2'
uv=[0,0,1,1]
",
            ),
        ],
        "[nqp.viewer]
tags=[{when='true',tag=true,shade=false}]",
    )
    .with(
        "fonts/fixture.ttf",
        include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice(),
    );
    let dialogue = |variant| {
        let mut dialogue = quest_popup("fixture.greeting", u32::from(variant) + 44);
        if let ServerMessage::NpcDialog { style, quest, .. } = &mut dialogue {
            *style = DialogStyle::Viewer;
            *quest = Some(DialogQuest {
                quest: 1,
                step: 1,
                variant,
            });
        }
        dialogue
    };
    let script = incoming(WorldScript::new(OWN), 104, [dialogue(0)]);
    let script = incoming(script, 105, [dialogue(1)]);
    let script = incoming(
        script,
        106,
        [ServerMessage::QuestReward {
            quest: 1,
            rewards: vec![QuestRewardEntry {
                kind: QuestRewardKind::Item,
                item: 6002,
                count: 1,
            }],
        }],
    );
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "quests",
            "[[row]]
id=1
title='fixture.title'",
        );
        let mut items = String::new();
        for (id, texture) in [(6000, "kill"), (6001, "item"), (6002, "reward")] {
            writeln!(
                items,
                "[[row]]
id={id}
name='fixture.item'
icon='tex/fixture-{texture}.ktx2'"
            )
            .unwrap();
        }
        add_quest_table(content, "items", &items);
        add_quest_table(
            content,
            "quest_locations",
            "[[row]]
id=1
kind='monster'
name='fixture.kill'
show_point=false",
        );
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]
quest=1
step=1
variant=0
kills=[{templates=[7],count=4,label=1,item=6000}]
needs=[{kind='item',item=6001,count=2},{kind='money',count=275,source=1}]
rewards=[{kind='item',item=6002,count=1}]
[[row]]
quest=1
step=1
variant=1
needs=[{kind='item',item=6001,count=2}]",
        );
    });
    deliver(&mut front, &mut clock, 104);
    assert_eq!(
        text_control(&front, "quest_viewer", "group_0/txt_needs_first_0"),
        "Supplies"
    );
    assert_eq!(
        text_control(&front, "quest_viewer", "group_0/txt_needs_second_0"),
        "Practice target"
    );
    assert_eq!(
        text_control(&front, "quest_viewer", "group_2/txt_needs_second_2"),
        "275"
    );
    assert!(text_control(&front, "quest_viewer", "group_2/txt_needs_count_2").is_empty());
    let id = front.ui.windows.named_window("quest_viewer").unwrap();
    let tree = &front.ui.windows.window(id).unwrap().tree;
    assert!(tree.is_visible(tree.find(["group_1", "btn_needs_1"]).unwrap()));
    assert!(tree.is_visible(tree.find(["group_0", "btn_return_0"]).unwrap()));
    assert!(!tree.is_visible(tree.find(["group_bottom", "btn_close"]).unwrap()));
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let order = |draw: &UiDrawList, name: &str| {
        let asset = format!("tex/fixture-{name}.ktx2");
        draw.quads
            .iter()
            .rposition(|quad| quad.texture.asset_id() == Some(asset.as_str()))
            .unwrap()
    };
    let kill = order(&draw, "kill");
    let item = order(&draw, "item");
    let reward = order(&draw, "reward");
    assert!(order(&draw, "frame-0") < kill && kill < item && item < reward);
    assert!(order(&draw, "frame-1") < kill && order(&draw, "reward-frame") < kill);
    assert!(reward < order(&draw, "tag"));
    assert!(
        draw.quads[kill + 1..item]
            .iter()
            .any(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)) && quad.colour == 0xff345678)
    );
    // UIS-065 (Q-2487): no text of the quest windows hides under an icon; each count draws again over its icon.
    let icon = |quad: &cs_ui::draw::UiQuad| {
        quad.texture.asset_id().is_some_and(|id| {
            [
                "tex/fixture-kill.ktx2",
                "tex/fixture-item.ktx2",
                "tex/fixture-reward.ktx2",
            ]
            .contains(&id)
        })
    };
    assert_eq!(crate::texts_under_icons(&mut front, icon), Vec::<String>::new());

    assert_eq!(
        text_control(&front, "quest_viewer", "group_0/txt_return_second_0"),
        "1"
    );
    assert!(!text_control(&front, "quest_viewer", "group_0/txt_return_first_0").is_empty());

    // Q-1674: reopened with no rewards after a populated one, nothing of the old rewards stays: no text, icon,
    // tag or reward button.
    deliver(&mut front, &mut clock, 105);
    for role in ["group_0/txt_return_first_0", "group_0/txt_return_second_0"] {
        assert_eq!(text_control(&front, "quest_viewer", role), "", "{role}");
    }
    let tree = &front.ui.windows.window(id).unwrap().tree;
    for path in [
        &["group_0", "btn_return_0"][..],
        &["group_0", "txt_return_first_0"],
        &["group_0", "txt_return_second_0"],
        &["img_tag_1"],
    ] {
        assert!(
            !tree.is_visible(tree.find(path.iter().copied()).unwrap()),
            "{path:?}"
        );
    }
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    for stale in [
        "tex/fixture-reward.ktx2",
        "tex/fixture-tag.ktx2",
        "tex/fixture-reward-frame.ktx2",
    ] {
        assert!(
            !draw
                .quads
                .iter()
                .any(|quad| quad.texture.asset_id() == Some(stale)),
            "{stale} is still drawn"
        );
    }
    let window = front.ui.windows.window(id).unwrap();
    let [l, t, r, b] = window.rect();
    let [width, height] = front.ui.windows.viewport().map(|side| side as i32);
    assert_eq!([l, t], [(width - (r - l)) / 2, (height - (b - t)) / 2]);
    assert_eq!(b - t, window.tree.scale().pixels(130));
    assert!(!window.tree.hit_root(CursorPosition {
        x: f64::from(l + 10),
        y: f64::from(b + 1)
    }));

    deliver(&mut front, &mut clock, 106);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    assert!(order(&draw, "popup-frame") < order(&draw, "reward"));
}

#[test]
fn t_nqp_05_empty_ready_money_and_overfilled_needs_do_not_toast() {
    use cs_client::session::messages::{AreaSize, InventoryReason, ItemInst, Pos, SlotChange};
    let source = audit_source(&[("quest_complete", super::progress_layout())], "");
    let active = |quest| QuestRecord {
        quest,
        status: QuestStatus::Active,
        step: 1,
        variant: 0,
        counters: vec![],
        completions: 0,
        completed_at: None,
    };
    let update = |money, changes| ServerMessage::InventoryUpdate {
        reason: InventoryReason::PickUp,
        money,
        changes,
        weight: None,
        areas: None,
        notice: None,
    };
    let script = incoming(
        WorldScript::new(OWN),
        126,
        [
            ServerMessage::Inventory {
                money: 0,
                weight: 0,
                capacity: 100,
                areas: vec![AreaSize { area: 1, size: 8 }],
                slots: vec![],
            },
            ServerMessage::QuestList {
                part: 0,
                parts: 1,
                records: vec![active(1), active(2)],
            },
        ],
    );
    let script = incoming(
        script,
        127,
        [ServerMessage::QuestUpdate {
            record: QuestRecord {
                status: QuestStatus::Ready,
                ..active(1)
            },
            deleted: false,
            reason: QuestUpdateReason::Ready,
        }],
    );
    let script = incoming(script, 128, [update(Some(3), vec![])]);
    let script = incoming(
        script,
        129,
        [update(
            None,
            vec![SlotChange {
                pos: Pos { area: 1, index: 0 },
                inst: Some(ItemInst {
                    serial: 1,
                    item: 6000,
                    count: 4,
                    state: 0,
                    durability: 0,
                    expires: None,
                    props: vec![],
                }),
            }],
        )],
    );
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "quests",
            "[[row]]
id=1
title='fixture.title'
[[row]]
id=2
title='fixture.title'",
        );
        add_quest_table(
            content,
            "items",
            "[[row]]
id=6000
name='fixture.item'",
        );
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]
quest=1
step=1
variant=0
[[row]]
quest=2
step=1
variant=0
needs=[{kind='item',item=6000,count=3},{kind='money',count=10}]",
        );
    });
    for action in 126..=129 {
        deliver(&mut front, &mut clock, action);
        assert!(
            !visible(&front, "quest_complete"),
            "action {action} showed a completion notice"
        );
    }
}

#[test]
fn t_nqp_03_talk_closes_an_open_helper_popup() {
    let source = audit_source(&[("quest_popup", POPUP_LAYOUT), ("npc_dialogue", "")], "");
    let mut talk = quest_popup("fixture.goal", 96);
    if let ServerMessage::NpcDialog { style, .. } = &mut talk {
        *style = DialogStyle::Talk;
    }
    let script = incoming(WorldScript::new(OWN), 130, [snapshot()]);
    let script = incoming(script, 131, [talk]);
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "[[row]]
id=1
event='greeting'
speaker='popup'
text='fixture.goal'
time=3.0
priority=1",
        );
    });
    deliver(&mut front, &mut clock, 130);
    assert!(visible(&front, "quest_popup"));
    deliver(&mut front, &mut clock, 131);
    assert!(visible(&front, "npc_dialogue"));
    assert!(!visible(&front, "quest_popup"));
}

#[test]
fn t_nqp_06_guide_pages_forward_and_can_disable_title_actions() {
    let source = audit_source(
        &[
            (
                "helper",
                "
[[root.children]]
kind='window'
id='guide'
rect=[10,20,350,150]
[[root.children.children]]
kind='button'
id='btn_up'
rect=[0,0,40,20]
[[root.children.children]]
kind='button'
id='btn_down'
rect=[45,0,85,20]
[[root.children.children]]
kind='button'
id='btn_title0'
rect=[0,25,120,50]
[[root.children.children]]
kind='text'
id='text_page'
rect=[0,55,120,80]
font={role='ui',size=12}
",
            ),
            ("quest_viewer", ""),
        ],
        "[nqp.helper]
tabs=[{tab='guide',groups=['guide']}]
[nqp.guide]
per_page=1
title_opens_viewer=false",
    )
    .with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "bind=[{action='window:helper',keys=['F10']}]",
    );
    let (mut front, mut clock, _) = crate::movement_session_from(WorldScript::new(OWN), &source, |content| {
        add_quest_table(
            content,
            "quests",
            "[[row]]
id=1
title='fixture.title'
[[row]]
id=2
title='fixture.goal'",
        );
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]
quest=1
step=1
variant=0
[[row]]
quest=2
step=1
variant=0",
        );
    });
    super::super::key(&mut front, cs_platform::input::KeyCode::F10, true);
    clock.run(&mut front);
    assert_eq!(text_control(&front, "helper", "text_page"), "1 / 2");
    ui_click(&mut front, &mut clock, "helper", "btn_up");
    assert_eq!(text_control(&front, "helper", "text_page"), "2 / 2");
    ui_click(&mut front, &mut clock, "helper", "btn_title0");
    assert!(visible(&front, "helper"));
    assert!(!visible(&front, "quest_viewer"));
    ui_click(&mut front, &mut clock, "helper", "btn_down");
    assert_eq!(text_control(&front, "helper", "text_page"), "1 / 2");
}

/// NQP-047, NQP-048 (#241): the guide lists a quest for a class whose `line` its `classes` names, with `classes` from
/// the package, which the loader keeps out of `content.tables`. A character of class 110 (line 103) sees both quests:
/// one for anyone and one for classes 103 and 203.
#[test]
fn nqp_048_the_guide_lists_a_quest_for_the_class_line_from_a_packaged_classes_table() {
    let mut source = audit_source(
        &[
            (
                "helper",
                "
[[root.children]]
kind='window'
id='guide'
rect=[10,20,350,150]
[[root.children.children]]
kind='button'
id='btn_up'
rect=[0,0,40,20]
[[root.children.children]]
kind='button'
id='btn_down'
rect=[45,0,85,20]
[[root.children.children]]
kind='button'
id='btn_title0'
rect=[0,25,120,50]
[[root.children.children]]
kind='text'
id='text_page'
rect=[0,55,120,80]
font={role='ui',size=12}
",
            ),
            ("quest_viewer", ""),
        ],
        "[nqp.helper]
tabs=[{tab='guide',groups=['guide']}]
[nqp.guide]
per_page=1",
    )
    .with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "bind=[{action='window:helper',keys=['F10']}]",
    );
    super::add_package_table(
        &mut source,
        "classes",
        "[[row]]
id=103
nation=1
line=103
name='fixture.title'
[[row]]
id=110
nation=1
line=103
name='fixture.title'",
    );
    let character = crate::CHARACTERS.replace("class = 1\n", "class = 110\n");
    let port = crate::StubConfig::parse(crate::fixture::stub(&character, "").as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(WorldScript::new(OWN));
    let (mut front, mut clock, _) = crate::movement_session_with_port(port, &source, "0.05", |content| {
        add_quest_table(
            content,
            "quests",
            "[[row]]
id=1
title='fixture.title'
[[row]]
id=2
title='fixture.goal'
classes=[103,203]",
        );
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]
quest=1
step=1
variant=0
[[row]]
quest=2
step=1
variant=0",
        );
    });
    assert_eq!(front.world_player().unwrap().character.summary.class, 110);
    assert!(!front.content.tables.contains_key("classes"));
    super::super::key(&mut front, cs_platform::input::KeyCode::F10, true);
    clock.run(&mut front);
    assert_eq!(text_control(&front, "helper", "text_page"), "1 / 2");
}

/// The guide of the giver entry tests (NQP-048, Q-2617, Q-2618): `slots` entries a page, each with its title, summary
/// and map button.
fn giver_guide_layout(slots: usize) -> String {
    let mut layout = String::from(
        "
[[root.children]]
kind='window'
id='guide'
rect=[10,20,390,290]
[[root.children.children]]
kind='text'
id='text_page'
rect=[0,0,120,20]
font={role='ui',size=12}
",
    );
    for slot in 0..slots {
        let (top, bottom) = (25 + 50 * slot, 45 + 50 * slot);
        layout.push_str(&format!(
            "
[[root.children.children]]
kind='button'
id='btn_title{slot}'
rect=[0,{top},120,{bottom}]
[[root.children.children]]
kind='text'
id='text_guide{slot}'
rect=[125,{top},300,{bottom}]
font={{role='ui',size=12}}
[[root.children.children]]
kind='button'
id='btn_select_{slot}'
rect=[305,{top},345,{bottom}]
"
        ));
    }
    layout
}

/// The quest map shows its place's caption.
const GIVER_MAP: &str = "
[[root.children]]
kind='text'
id='txt_map_desc'
rect=[10,10,300,30]
font={role='ui',size=12}
";

/// Four class lines (101 to 104) for nation 1; nation 2's classes 111 to 114 are of those lines.
const GIVER_CLASSES: &str = "
[[row]]
id=101
nation=1
line=101
name='fixture.title'
[[row]]
id=102
nation=1
line=102
name='fixture.title'
[[row]]
id=103
nation=1
line=103
name='fixture.title'
[[row]]
id=104
nation=1
line=104
name='fixture.title'
[[row]]
id=111
nation=2
line=101
name='fixture.title'
[[row]]
id=112
nation=2
line=102
name='fixture.title'
[[row]]
id=113
nation=2
line=103
name='fixture.title'
[[row]]
id=114
nation=2
line=104
name='fixture.title'
";

/// The texts of the giver entry tests: each nation and class line's title, summary and place, the quest's own, and
/// the titles of the ordered quests.
fn giver_strings() -> String {
    let mut strings = String::from(
        "\"giver.title\" = \"Own title\"\n\"giver.summary\" = \"Own summary\"\n\"giver.place1\" = \"Own place\"\n",
    );
    for nation in 1..=2 {
        for line in 1..=4 {
            strings.push_str(&format!(
                "\"giver.title{nation}{line}\" = \"Title {nation}-{line}\"\n\
                 \"giver.summary{nation}{line}\" = \"Summary {nation}-{line}\"\n\
                 \"giver.place{nation}{line}\" = \"Place {nation}-{line}\"\n"
            ));
        }
    }
    for quest in 1..=5 {
        strings.push_str(&format!("\"giver.quest{quest}\" = \"Quest {quest}\"\n"));
    }
    strings
}

/// A session of a level 7 character of `nation` and `class` with the guide open, its package holding `classes`,
/// `quest_locations` (1 and 11 to 24, each with its caption), `quests` and a first step for each of `ids`, all
/// compiled as a release ships them, so the content loader places them.
fn giver_guide(
    nation: u8,
    class: u16,
    slots: usize,
    quests: &str,
    ids: &[u32],
) -> (cs_client::front::FrontRuntime, crate::FrameLoop) {
    let layout = giver_guide_layout(slots);
    let mut source = audit_source(
        &[
            ("helper", layout.as_str()),
            ("quest_viewer", ""),
            ("quest_map", GIVER_MAP),
        ],
        &format!("[nqp.helper]\ntabs=[{{tab='guide',groups=['guide']}}]\n[nqp.guide]\nper_page={slots}"),
    )
    .with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "bind=[{action='window:helper',keys=['F10']}]",
    );
    let strings = cs_formats::strings::parse_source("en", "giver", giver_strings().as_bytes()).unwrap();
    source.insert(
        "strings/en/giver.csstr",
        cs_formats::strings::write(&strings).unwrap(),
    );
    super::add_package_table(&mut source, "classes", GIVER_CLASSES);
    let locations: String = [1, 11, 12, 13, 14, 21, 22, 23, 24]
        .iter()
        .map(|id| {
            format!("[[row]]\nid={id}\nkind='npc'\nzone=14\ncaption='giver.place{id}'\nshow_point=false\n")
        })
        .collect();
    super::add_package_table(&mut source, "quest_locations", &locations);
    super::add_package_table(&mut source, "quests", quests);
    let steps: String = ids
        .iter()
        .map(|id| format!("[[row]]\nquest={id}\nstep=1\nvariant=0\n"))
        .collect();
    super::add_package_table(&mut source, "quest_steps", &steps);
    let character = crate::CHARACTERS
        .replace("nation = 1\n", &format!("nation = {nation}\n"))
        .replace("class = 1\n", &format!("class = {class}\n"));
    let port = crate::StubConfig::parse(crate::fixture::stub(&character, "").as_bytes())
        .unwrap()
        .into_port(3, "|")
        .unwrap()
        .with_world_script(WorldScript::new(OWN));
    let (mut front, mut clock, _) = crate::movement_session_with_port(port, &source, "0.05", |_| {});
    let summary = &front.world_player().unwrap().character.summary;
    assert_eq!((summary.nation, summary.class), (nation, class));
    assert!(!front.content.tables.contains_key("classes"));
    assert!(front.content.tables.contains_key("quests"));
    super::super::key(&mut front, cs_platform::input::KeyCode::F10, true);
    clock.run(&mut front);
    assert!(visible(&front, "helper"));
    (front, clock)
}

/// NQP-048, NQS-040 (Q-2618, #251): one quest with a giver entry for each nation and class line, each with its own
/// title, summary and place, from a package. Each of the 8 characters (2 nations × 4 classes; nation 2's are classes
/// that fit an entry only through their `line`) sees its own entry's title and summary in the guide, and "See Map"
/// opens its own entry's place, not the quest's.
#[test]
fn nqp_048_q2618_each_nation_and_class_sees_the_title_summary_and_place_of_its_giver_entry() {
    let givers: Vec<String> = (1..=2)
        .flat_map(|nation| {
            (1..=4).map(move |line| {
                format!(
                    "{{template=7,nations=[{nation}],classes=[{}],title='giver.title{nation}{line}',\
                     summary='giver.summary{nation}{line}',location={nation}{line}}}",
                    100 + line
                )
            })
        })
        .collect();
    let quests = format!(
        "[[row]]\nid=1\ntitle='giver.title'\nsummary='giver.summary'\nlocation=1\ngiver=[{}]",
        givers.join(",")
    );
    for nation in 1..=2u8 {
        for line in 1..=4u16 {
            let class = if nation == 1 { 100 + line } else { 110 + line };
            let (mut front, mut clock) = giver_guide(nation, class, 1, &quests, &[1]);
            let who = format!("nation {nation}, class {class}");
            assert_eq!(text_control(&front, "helper", "text_page"), "1 / 1", "{who}");
            assert_eq!(
                text_control(&front, "helper", "btn_title0"),
                format!("Title {nation}-{line}"),
                "{who}"
            );
            assert_eq!(
                text_control(&front, "helper", "text_guide0"),
                format!("Summary {nation}-{line}"),
                "{who}"
            );
            ui_click(&mut front, &mut clock, "helper", "btn_select_0");
            assert!(visible(&front, "quest_map"), "{who}");
            assert_eq!(
                text_control(&front, "quest_map", "txt_map_desc"),
                format!("Place {nation}-{line}"),
                "{who}"
            );
        }
    }
}

/// NQP-048 (Q-2617, #251): the guide lists quests by the `guide_order` of the first giver entry, by `list_order`,
/// that fits the player; quests without one, also those whose entries all fit other characters, follow the others
/// in the table's order, as do equal orders. For a nation 1 character of class 101: quest 3's fitting entries are
/// taken by `list_order` (10 before 20, so order 1), and its entry for nation 2 (order 0) does not count; quests 2 and
/// 5 share order 5; quest 1 has no giver and quest 4 only one for nation 2.
#[test]
fn nqp_048_q2617_the_guide_lists_quests_by_the_guide_order_of_the_fitting_giver_entry() {
    let quests = "
[[row]]
id=1
title='giver.quest1'
[[row]]
id=2
title='giver.quest2'
giver=[{template=7,guide_order=5}]
[[row]]
id=3
title='giver.quest3'
giver=[{template=7,list_order=20,guide_order=7},{template=7,list_order=10,guide_order=1},{template=7,nations=[2],list_order=0,guide_order=0}]
[[row]]
id=4
title='giver.quest4'
giver=[{template=7,nations=[2],guide_order=0}]
[[row]]
id=5
title='giver.quest5'
giver=[{template=7,classes=[101],guide_order=5}]";
    let (front, _) = giver_guide(1, 101, 5, quests, &[1, 2, 3, 4, 5]);
    let titles: Vec<_> = (0..5)
        .map(|slot| text_control(&front, "helper", &format!("btn_title{slot}")))
        .collect();
    assert_eq!(titles, ["Quest 3", "Quest 2", "Quest 5", "Quest 1", "Quest 4"]);
}

/// NQP-048 (Q-2620): a quest whose fitting giver entry gives no `guide_order`, or that no entry fits, is listed by
/// the quest's own `guide_order`; quests without either follow the others in the table's order. For a nation 1
/// character of class 101: quest 3's only entry is for nation 2 (its 9 does not count), so its own 0 places it first;
/// quest 2's entry gives 1; quest 4's fitting entry gives none, so its own 2; quest 1 has no giver and its own 3;
/// quest 5 has neither.
#[test]
fn nqp_048_q2620_the_guide_falls_back_to_the_quests_own_guide_order() {
    let quests = "
[[row]]
id=1
title='giver.quest1'
guide_order=3
[[row]]
id=2
title='giver.quest2'
guide_order=8
giver=[{template=7,guide_order=1}]
[[row]]
id=3
title='giver.quest3'
guide_order=0
giver=[{template=7,nations=[2],guide_order=9}]
[[row]]
id=4
title='giver.quest4'
guide_order=2
giver=[{template=7,list_order=1}]
[[row]]
id=5
title='giver.quest5'
giver=[{template=7,classes=[101]}]";
    let (front, _) = giver_guide(1, 101, 5, quests, &[1, 2, 3, 4, 5]);
    let titles: Vec<_> = (0..5)
        .map(|slot| text_control(&front, "helper", &format!("btn_title{slot}")))
        .collect();
    assert_eq!(titles, ["Quest 3", "Quest 2", "Quest 4", "Quest 1", "Quest 5"]);
}

/// NQP-048, NQS-040 (Q-2617, Q-2618, #251): a package whose giver entries carry none of the five fields lists its
/// quests as before: in the table's order, each with the quest's own title and summary, and "See Map" opens the
/// quest's own place, though an entry fits the character.
#[test]
fn nqp_048_q2618_giver_entries_without_the_fields_show_the_quests_own_values_in_the_tables_order() {
    let quests = "
[[row]]
id=1
title='giver.title'
summary='giver.summary'
location=1
giver=[{template=7,nations=[1],list_order=4},{template=7,nations=[2]}]
[[row]]
id=2
title='giver.quest2'
giver=[{template=7}]
[[row]]
id=3
title='giver.quest3'";
    let (mut front, mut clock) = giver_guide(1, 101, 3, quests, &[1, 2, 3]);
    let titles: Vec<_> = (0..3)
        .map(|slot| text_control(&front, "helper", &format!("btn_title{slot}")))
        .collect();
    assert_eq!(titles, ["Own title", "Quest 2", "Quest 3"]);
    assert_eq!(text_control(&front, "helper", "text_guide0"), "Own summary");
    ui_click(&mut front, &mut clock, "helper", "btn_select_0");
    assert!(visible(&front, "quest_map"));
    assert_eq!(text_control(&front, "quest_map", "txt_map_desc"), "Own place");
}

/// NQP-048 (Q-2271): a helper layout with two pairs of page arrows, the guide's in its own group and a later group's
/// pair after it. By LAY-030 the later pair wins an unqualified search, so the release names the guide's pair by path
/// in `nqp.windows.helper.ids`; then the guide's own `btn_up` and `btn_down` turn its pages, and the later group's
/// arrows leave the page alone. Without the paths the guide's arrows do nothing.
#[test]
fn t_nqp_06_q2271_the_guide_arrows_named_by_path_turn_its_pages_beside_a_second_pair() {
    const HELPER: &str = "
[[root.children]]
kind='window'
id='group_questguide'
rect=[10,20,350,150]
[[root.children.children]]
kind='button'
id='btn_down'
rect=[0,0,40,20]
[[root.children.children]]
kind='button'
id='btn_up'
rect=[45,0,85,20]
[[root.children.children]]
kind='button'
id='btn_title0'
rect=[0,25,120,50]
[[root.children.children]]
kind='text'
id='text_page'
rect=[0,55,120,80]
font={role='ui',size=12}
[[root.children]]
kind='window'
id='group_help_menu'
rect=[360,20,420,150]
[[root.children.children]]
kind='button'
id='btn_up'
rect=[0,0,40,20]
[[root.children.children]]
kind='button'
id='btn_down'
rect=[0,100,40,120]
";
    let session = |ids: &str| {
        let source = audit_source(
            &[("helper", HELPER), ("quest_viewer", "")],
            &format!(
                "[nqp.helper]
tabs=[{{tab='guide',groups=['group_questguide']}}]
[nqp.guide]
per_page=1
title_opens_viewer=false
{ids}"
            ),
        )
        .with(
            cs_profile::engine::controls::BINDINGS_FILE,
            "bind=[{action='window:helper',keys=['F10']}]",
        );
        let (mut front, mut clock, _) =
            crate::movement_session_from(WorldScript::new(OWN), &source, |content| {
                add_quest_table(
                    content,
                    "quests",
                    "[[row]]\nid=1\ntitle='fixture.title'\n[[row]]\nid=2\ntitle='fixture.goal'",
                );
                add_quest_table(
                    content,
                    "quest_steps",
                    "[[row]]\nquest=1\nstep=1\nvariant=0\n[[row]]\nquest=2\nstep=1\nvariant=0",
                );
            });
        super::super::key(&mut front, cs_platform::input::KeyCode::F10, true);
        clock.run(&mut front);
        (front, clock)
    };
    // A click on the node at `path` from the helper's root, wherever the roles resolve.
    let click = |front: &mut cs_client::front::FrontRuntime, clock: &mut crate::FrameLoop, path: &str| {
        use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton};
        let id = front.ui.windows.named_window("helper").unwrap();
        let tree = &front.ui.windows.window(id).unwrap().tree;
        let [l, t, r, b] = tree.node(tree.find(path.split('/')).unwrap()).unwrap().rect;
        let position = CursorPosition {
            x: f64::from(l + r) / 2.0,
            y: f64::from(t + b) / 2.0,
        };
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
    };
    let page = |front: &cs_client::front::FrontRuntime| text_control(front, "helper", "text_page");

    let (mut front, mut clock) = session(
        "[nqp.windows.helper.ids]
btn_up='group_questguide/btn_up'
btn_down='group_questguide/btn_down'",
    );
    assert_eq!(page(&front), "1 / 2");
    click(&mut front, &mut clock, "group_help_menu/btn_up");
    click(&mut front, &mut clock, "group_help_menu/btn_down");
    assert_eq!(
        page(&front),
        "1 / 2",
        "the other group's arrows leave the guide's page"
    );
    click(&mut front, &mut clock, "group_questguide/btn_up");
    assert_eq!(page(&front), "2 / 2", "the guide's btn_up turns forward");
    click(&mut front, &mut clock, "group_help_menu/btn_down");
    assert_eq!(page(&front), "2 / 2");
    click(&mut front, &mut clock, "group_questguide/btn_down");
    assert_eq!(page(&front), "1 / 2", "the guide's btn_down turns back");

    // Without the paths the later pair wins (LAY-030), and the guide's own arrows do nothing.
    let (mut front, mut clock) = session("");
    click(&mut front, &mut clock, "group_questguide/btn_up");
    assert_eq!(page(&front), "1 / 2");
}

/// T-NQP-06 (Q-1674): a guide search with no hits after one with hits shows nothing of the earlier page: no page
/// number, title, summary, level line or map button, and the paging and title controls do nothing.
#[test]
fn t_nqp_06_guide_search_without_hits_after_hits_shows_nothing_stale() {
    let source = audit_source(
        &[
            (
                "helper",
                "
[[root.children]]
kind='window'
id='guide'
rect=[10,20,350,220]
[[root.children.children]]
kind='button'
id='btn_up'
rect=[0,0,40,20]
[[root.children.children]]
kind='button'
id='btn_down'
rect=[45,0,85,20]
[[root.children.children]]
kind='button'
id='btn_title0'
rect=[0,25,120,50]
[[root.children.children]]
kind='text'
id='text_page'
rect=[0,55,120,80]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='text_guide0'
rect=[0,85,200,105]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='text_lvexp_0'
rect=[0,110,200,130]
font={role='ui',size=12}
[[root.children.children]]
kind='button'
id='btn_select_0'
rect=[205,25,245,50]
[[root.children.children]]
kind='entry'
id='edit_level'
rect=[0,135,60,155]
font={role='ui',size=12}
[[root.children.children]]
kind='button'
id='btn_check'
rect=[65,135,120,155]
",
            ),
            ("quest_viewer", ""),
            ("quest_map", ""),
        ],
        "[nqp.helper]
tabs=[{tab='guide',groups=['guide']}]
[nqp.guide]
per_page=1",
    )
    .with(
        cs_profile::engine::controls::BINDINGS_FILE,
        "bind=[{action='window:helper',keys=['F10']}]",
    );
    let (mut front, mut clock, _) = crate::movement_session_from(WorldScript::new(OWN), &source, |content| {
        add_quest_table(
            content,
            "quest_locations",
            "[[row]]\nid=1\nkind='npc'\nzone=14\nname='fixture.kill'\nshow_point=false",
        );
        add_quest_table(
            content,
            "quests",
            "[[row]]
id=1
title='fixture.title'
summary='fixture.goal'
level_min=1
level_max=2
location=1
[[row]]
id=2
title='fixture.goal'
level_min=1
level_max=2",
        );
        add_quest_table(
            content,
            "quest_steps",
            "[[row]]\nquest=1\nstep=1\nvariant=0\n[[row]]\nquest=2\nstep=1\nvariant=0",
        );
    });
    super::super::key(&mut front, cs_platform::input::KeyCode::F10, true);
    clock.run(&mut front);
    assert!(visible(&front, "helper"));
    let search = |front: &mut cs_client::front::FrontRuntime, clock: &mut crate::FrameLoop, level: &str| {
        let id = front.ui.windows.named_window("helper").unwrap();
        let edit = front.hud().unwrap().m10_control("helper", "edit_level").unwrap();
        front
            .ui
            .windows
            .window_mut(id)
            .unwrap()
            .tree
            .node_mut(edit)
            .unwrap()
            .text = Some(level.into());
        ui_click(front, clock, "helper", "btn_check");
    };
    let shown = |front: &cs_client::front::FrontRuntime, role: &str| {
        let id = front.ui.windows.named_window("helper").unwrap();
        let node = front.hud().unwrap().m10_control("helper", role).unwrap();
        front.ui.windows.window(id).unwrap().tree.is_visible(node)
    };
    search(&mut front, &mut clock, "1");
    assert_eq!(text_control(&front, "helper", "text_page"), "1 / 2");
    assert_eq!(text_control(&front, "helper", "btn_title0"), "Field work");
    assert_eq!(text_control(&front, "helper", "text_guide0"), "Bring supplies");
    assert!(!text_control(&front, "helper", "text_lvexp_0").is_empty());
    assert!(shown(&front, "btn_title0") && shown(&front, "btn_select_0"));

    search(&mut front, &mut clock, "3");
    for role in ["text_page", "btn_title0", "text_guide0", "text_lvexp_0"] {
        assert_eq!(text_control(&front, "helper", role), "", "{role}");
    }
    assert!(!shown(&front, "btn_title0"), "btn_title0");
    assert!(!shown(&front, "btn_select_0"), "btn_select_0");
    for role in ["btn_up", "btn_down", "btn_title0", "btn_select_0"] {
        ui_click(&mut front, &mut clock, "helper", role);
        assert_eq!(text_control(&front, "helper", "text_page"), "", "{role}");
        assert!(!visible(&front, "quest_viewer"), "{role}");
        assert!(!visible(&front, "quest_map"), "{role}");
    }
}

fn self_stats(hp: u32, experience: u64) -> ServerMessage {
    ServerMessage::SelfStats {
        hp,
        hp_max: 100,
        mp: 20,
        mp_max: 40,
        stats: vec![],
        experience,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
    }
}

#[test]
fn t_nqp_052_helper_mute_exception_and_respawn_removal() {
    let source = audit_source(
        &[("quest_popup", POPUP_LAYOUT)],
        "
[nqp.helper]
always=['hp_low']
removes=[{event='respawn',removes='hp_low'}]
",
    );
    let script = incoming(
        WorldScript::new(OWN),
        110,
        [snapshot(), self_stats(100, 0), self_stats(20, 0)],
    );
    let script = incoming(
        script,
        112,
        [ServerMessage::Respawn {
            zone: 14,
            position: [0.0; 3],
            heading: 0.0,
            hp: 100,
            mp: 40,
        }],
    );
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "
[[row]]
id=1
event='greeting'
speaker='popup'
text='fixture.title'
time=10.0
priority=1
[[row]]
id=2
event='hp_low'
speaker='popup'
text='fixture.goal'
time=10.0
priority=1
",
        );
    });
    front
        .settings_store()
        .commit("helper.mute_messages", true.into())
        .unwrap();
    deliver(&mut front, &mut clock, 110);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Bring supplies");
    deliver(&mut front, &mut clock, 112);
    assert!(!visible(&front, "quest_popup"));
}

#[test]
fn t_nqp_025_popup_uses_choice_free_text_and_fades_between_timeouts() {
    let source = audit_source(
        &[("quest_popup", POPUP_LAYOUT)],
        "
[nqp.popup]
max_time=0.25
max_time_helper=0.6
fade=0.25
helper_colour=0xff345678
",
    );
    let script = incoming(WorldScript::new(OWN), 113, [snapshot()]);
    let script = incoming(script, 114, [quest_popup("fixture.title", 124)]);
    let (mut front, mut clock, recording) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "
[[row]]
id=1
event='greeting'
speaker='popup'
text='fixture.goal'
time=3.0
priority=1
",
        );
    });
    deliver(&mut front, &mut clock, 113);
    deliver(&mut front, &mut clock, 114);
    let window = front.ui.windows.named_window("quest_popup").unwrap();
    assert_ne!(front.ui.windows.focused(), Some(window));
    let [talk, extended, button] = {
        let hud = front.hud().unwrap();
        ["txt_talk", "txt_talk_ext", "btn_1"].map(|role| hud.m10_control("quest_popup", role).unwrap())
    };
    let tree = &front.ui.windows.window(window).unwrap().tree;
    assert!(
        tree.node(extended).unwrap().hidden
            && tree.node(button).unwrap().hidden
            && !tree.node(talk).unwrap().hidden
    );
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Bring supplies");
    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert!(
        front.quest_popup_open(),
        "helper duration should exceed the quest popup limit"
    );
    crate::run_until(&mut front, &mut clock, |front| !front.quest_popup_open());
    assert!(
        visible(&front, "quest_popup"),
        "the helper popup should still be fading"
    );
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Bring supplies");
    crate::run_until(&mut front, &mut clock, |front| front.quest_popup_open());
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Field work");
    let talk = front.ui.windows.window(window).unwrap().tree.node(talk).unwrap();
    assert!(matches!(&talk.kind, cs_formats::layout::NodeKind::Text(spec) if spec.colour == 0xff345678));
    crate::run_until(&mut front, &mut clock, |front| !front.quest_popup_open());
    assert!(
        visible(&front, "quest_popup"),
        "the quest popup should still be fading"
    );
    assert!(recording.requests().iter().any(|entry| {
        entry.request
            == M10::NpcDialogClose {
                token: 124,
                reason: DialogCloseReason::Timeout,
            }
            .into()
    }));
    crate::run_until(&mut front, &mut clock, |front| !visible(front, "quest_popup"));
}

/// NQP-025 (Q-2460): a popup whose `area_cover` lies over both buttons and the space beside them, later in the
/// layout order, so UIS-021's walk would ask it before them; with `drag`, a drag strip along the window's bottom,
/// beside the buttons and the area.
fn covered_popup_layout(drag: bool) -> String {
    let drag = if drag { "drag=[0,255,400,290]\n" } else { "" };
    format!(
        "{drag}
[[root.children]]
kind='text'
id='txt_talk'
rect=[10,5,390,55]
font={{role='ui',size=12}}
[[root.children]]
kind='text'
id='txt_talk_ext'
rect=[10,5,390,55]
font={{role='ui',size=12}}
[[root.children]]
kind='button'
id='btn_0'
rect=[20,200,100,230]
[[root.children]]
kind='button'
id='btn_1'
rect=[120,200,200,230]
[[root.children]]
kind='area'
id='area_cover'
area_kind='fixture'
rect=[0,180,400,250]
"
    )
}

/// A popup dialogue with `choices` labelled from the fixture strings.
fn popup_with_choices(token: u32, choices: usize) -> ServerMessage {
    let mut popup = quest_popup("fixture.title", token);
    if let ServerMessage::NpcDialog { choices: list, .. } = &mut popup {
        *list = ["fixture.goal", "fixture.item"]
            .into_iter()
            .take(choices)
            .map(|label| DialogChoice {
                label: id(label),
                args: vec![],
            })
            .collect();
    }
    popup
}

/// The quest popup's tree.
fn popup_tree(front: &crate::FrontRuntime) -> &cs_ui::tree::UiTree {
    let id = front.ui.windows.named_window("quest_popup").unwrap();
    &front.ui.windows.window(id).unwrap().tree
}

/// The centre of the popup's control `role`.
fn popup_point(front: &crate::FrontRuntime, role: &str) -> [f64; 2] {
    let tree = popup_tree(front);
    let node = front
        .hud()
        .unwrap()
        .m10_control("quest_popup", role)
        .or_else(|| tree.find([role]))
        .unwrap();
    let [l, t, r, b] = tree.node(node).unwrap().rect;
    [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0]
}

/// A point over `area_cover` beside both buttons.
fn beside_buttons(front: &crate::FrontRuntime) -> [f64; 2] {
    let tree = popup_tree(front);
    let [_, top, right, bottom] = tree.node(tree.find(["area_cover"]).unwrap()).unwrap().rect;
    [f64::from(right) - 20.0, f64::from(top + bottom) / 2.0]
}

/// Moves the cursor to `point` for a frame, then presses the left button there; returns whether the press reached
/// the world. The release follows in a frame of its own.
fn popup_press(front: &mut crate::FrontRuntime, clock: &mut crate::FrameLoop, [x, y]: [f64; 2]) -> bool {
    use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton};
    let position = CursorPosition { x, y };
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(front);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        position,
        synthetic: false,
    });
    clock.run(front);
    let world = front.input.frame.mouse.left.press;
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Released,
        position,
        synthetic: false,
    });
    clock.run(front);
    world
}

fn answers(recording: &crate::Recording) -> Vec<(u32, u8)> {
    recording
        .requests()
        .iter()
        .filter_map(|entry| match &entry.request {
            WorldRequest::M10(M10::NpcAnswer { token, choice, .. }) => Some((*token, *choice)),
            _ => None,
        })
        .collect()
}

/// NQP-025 (Q-2460): a session showing `popups` one after another in the covered layout, fading at once.
fn covered_popup_session(
    drag: bool,
    popups: Vec<ServerMessage>,
) -> (crate::FrontRuntime, crate::FrameLoop, crate::Recording) {
    let layout = covered_popup_layout(drag);
    let source = audit_source(&[("quest_popup", layout.as_str())], "[nqp.popup]\nfade=0.0");
    let script = incoming(WorldScript::new(OWN), 140, [snapshot()]);
    let script = incoming(script, 141, popups);
    let (mut front, mut clock, recording) = crate::movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 140);
    deliver(&mut front, &mut clock, 141);
    assert!(front.quest_popup_open());
    (front, clock, recording)
}

#[test]
fn t_nqp_025_q2460_buttons_take_the_press_under_a_covering_area() {
    let (mut front, mut clock, recording) = covered_popup_session(
        false,
        vec![popup_with_choices(150, 2), popup_with_choices(151, 2)],
    );
    let point = popup_point(&front, "btn_0");
    assert!(
        !popup_press(&mut front, &mut clock, point),
        "btn_0 takes its press"
    );
    assert_eq!(
        answers(&recording),
        [(150, 0)],
        "the area over btn_0 takes nothing"
    );
    crate::run_until(&mut front, &mut clock, |front| front.quest_popup_open());
    let point = popup_point(&front, "btn_1");
    assert!(
        !popup_press(&mut front, &mut clock, point),
        "btn_1 takes its press"
    );
    assert_eq!(answers(&recording), [(150, 0), (151, 1)]);
}

#[test]
fn t_nqp_025_q2460_a_press_beside_the_buttons_falls_through() {
    let (mut front, mut clock, recording) = covered_popup_session(false, vec![popup_with_choices(152, 2)]);
    let point = beside_buttons(&front);
    assert!(
        popup_press(&mut front, &mut clock, point),
        "a press on the covering area beside the buttons reaches the world"
    );
    let point = popup_point(&front, "txt_talk");
    assert!(
        popup_press(&mut front, &mut clock, point),
        "a press on the popup's text reaches the world"
    );
    assert!(answers(&recording).is_empty());
    assert!(front.quest_popup_open());
}

#[test]
fn t_nqp_025_q2460_a_press_in_the_drag_area_moves_the_popup() {
    use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton};
    let (mut front, mut clock, recording) = covered_popup_session(true, vec![popup_with_choices(153, 2)]);
    let window = front.ui.windows.named_window("quest_popup").unwrap();
    let tree = popup_tree(&front);
    let [l, t, r, b] = tree.node(tree.root().unwrap()).unwrap().drag.unwrap();
    let [x, y] = [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0];
    let before = front.ui.windows.window(window).unwrap().rect();
    let position = CursorPosition { x, y };
    front.queue_input(InputEvent::CursorMoved(position));
    clock.run(&mut front);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        position,
        synthetic: false,
    });
    clock.run(&mut front);
    assert!(
        !front.input.frame.mouse.left.press,
        "the drag area takes its press"
    );
    let moved = CursorPosition {
        x: x - 30.0,
        y: y - 20.0,
    };
    front.queue_input(InputEvent::CursorMoved(moved));
    clock.run(&mut front);
    assert_eq!(front.ui.windows.dragged_window(), Some(window));
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Released,
        position: moved,
        synthetic: false,
    });
    clock.run(&mut front);
    let after = front.ui.windows.window(window).unwrap().rect();
    assert_eq!([after[0] - before[0], after[1] - before[1]], [-30, -20]);
    assert!(answers(&recording).is_empty());
}

#[test]
fn t_nqp_025_q2460_a_hidden_button_takes_no_press() {
    let (mut front, mut clock, recording) = covered_popup_session(
        false,
        vec![popup_with_choices(154, 1), popup_with_choices(155, 0)],
    );
    // One choice shows `btn_1` alone: `btn_0`'s place falls through.
    let point = popup_point(&front, "btn_0");
    assert!(
        popup_press(&mut front, &mut clock, point),
        "hidden btn_0 takes nothing"
    );
    assert!(answers(&recording).is_empty());
    let point = popup_point(&front, "btn_1");
    assert!(!popup_press(&mut front, &mut clock, point));
    assert_eq!(answers(&recording), [(154, 0)]);
    // Without choices both buttons are hidden and every press falls through.
    crate::run_until(&mut front, &mut clock, |front| front.quest_popup_open());
    for role in ["btn_0", "btn_1"] {
        let point = popup_point(&front, role);
        assert!(
            popup_press(&mut front, &mut clock, point),
            "hidden {role} takes nothing"
        );
    }
    assert_eq!(answers(&recording), [(154, 0)]);
}

#[test]
fn t_nqp_025_q2460_the_pointer_shows_over_the_buttons_only() {
    use cs_platform::input::{CursorPosition, InputEvent};
    use cs_ui::tree::ButtonVisual;
    let (mut front, mut clock, _) = covered_popup_session(false, vec![popup_with_choices(156, 2)]);
    let visuals = |front: &crate::FrontRuntime| {
        let hud = front.hud().unwrap();
        ["btn_0", "btn_1"].map(|role| {
            let node = hud.m10_control("quest_popup", role).unwrap();
            popup_tree(front).node(node).unwrap().button_visual
        })
    };
    // Two frames at each place: UIS-020 lets a window keep the mouse for a frame after the cursor leaves it.
    let mut hover = |front: &mut crate::FrontRuntime, [x, y]: [f64; 2]| {
        for _ in 0..2 {
            front.queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
            clock.run(front);
        }
        (visuals(front), front.input.frame.mouse.pause_half_turn)
    };
    let point = popup_point(&front, "btn_0");
    assert_eq!(
        hover(&mut front, point),
        ([ButtonVisual::Hover, ButtonVisual::Normal], true)
    );
    let point = popup_point(&front, "btn_1");
    assert_eq!(
        hover(&mut front, point),
        ([ButtonVisual::Normal, ButtonVisual::Hover], true)
    );
    let point = beside_buttons(&front);
    assert_eq!(
        hover(&mut front, point),
        ([ButtonVisual::Normal; 2], false),
        "beside the buttons the popup does not use the mouse"
    );
}

#[test]
fn t_nqp_052_helper_filters_use_realm_weekday_and_hour_when_raised() {
    let source = audit_source(&[("quest_popup", POPUP_LAYOUT)], "");
    // Unix day 2 is Saturday. The offset starts Saturday at 23:59:59 and the local client advances into Sunday.
    let script = incoming(
        WorldScript::new(OWN),
        115,
        [
            ServerMessage::ServerClock {
                utc: 2 * 86_400 + 22 * 3600 + 3599,
                offset_minutes: 60,
            },
            snapshot(),
        ],
    );
    let script = incoming(script, 116, [snapshot()]);
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "
[[row]]
id=1
event='greeting'
speaker='popup'
hours=[23,23]
weekday=6
text='fixture.goal'
time=3.0
priority=1
[[row]]
id=2
event='greeting'
speaker='popup'
hours=[22,1]
weekday=0
text='fixture.title'
time=3.0
priority=1
",
        );
    });
    deliver(&mut front, &mut clock, 115);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Bring supplies");
    front.close_quest_popup();
    for _ in 0..21 {
        clock.run(&mut front);
    }
    deliver(&mut front, &mut clock, 116);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Field work");
}

#[test]
fn t_nqp_053_milestones_remember_all_passed_rows_until_zone_clear() {
    let source = audit_source(&[("quest_popup", POPUP_LAYOUT)], "")
        .with(cs_profile::MANIFEST_ID, "name='audit-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','quests_party_ui','helper_ui']")
        .with("profile/ui/helper.toml", "[hlp.events]\nzones=[{zones=[15],event='arrival',clear=true}]");
    let script = incoming(WorldScript::new(OWN), 117, [snapshot()]);
    let script = incoming(script, 118, [self_stats(80, 100)]);
    let script = incoming(script, 119, [self_stats(80, 200)]);
    let script = script.on_send(
        ClientMessage::Emote { action: 120 },
        [
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ),
            (4, ServerMessage::ZoneEntered { zone: 15 }),
        ],
    );
    let script = incoming(script, 121, [snapshot()]);
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "
[[row]]
id=1
event='milestone'
speaker='popup'
levels=[6,20]
text='fixture.goal'
time=3.0
priority=1
[[row]]
id=2
event='milestone'
speaker='popup'
levels=[7,20]
text='fixture.title'
suppressed=true
time=3.0
priority=1
[[row]]
id=3
event='milestone'
speaker='popup'
levels=[7,20]
experience=100
text='fixture.item'
time=3.0
priority=1
",
        );
    });
    deliver(&mut front, &mut clock, 117);
    assert!(
        !visible(&front, "quest_popup"),
        "the suppressed last row must consume the initial milestones"
    );
    deliver(&mut front, &mut clock, 118);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Supplies");
    front.close_quest_popup();
    deliver(&mut front, &mut clock, 119);
    assert!(
        !visible(&front, "quest_popup"),
        "later progress should not replay the tip"
    );
    deliver(&mut front, &mut clock, 120);
    crate::run_until(&mut front, &mut clock, |front| {
        front.screen() == crate::Screen::World
    });
    deliver(&mut front, &mut clock, 121);
    assert!(
        visible(&front, "quest_popup"),
        "zone clear should forget previously seen milestones"
    );
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Supplies");
}

#[test]
fn t_nqp_053_item_service_tips_filter_keys_and_dedupe_across_outcomes() {
    use cs_client::session::messages::{ItemCode, ServiceAction};
    let source = audit_source(
        &[("quest_popup", POPUP_LAYOUT)],
        "
[nqp.helper]
item_services=['fixture_upgrade']
once_queued=['item_service']
",
    );
    let result = |service, action, code, outcome| ServerMessage::ServiceResult {
        seq: 1,
        service,
        action,
        code,
        outcome,
        result: None,
        detail: None,
    };
    let perform = |service, outcome| result(service, ServiceAction::Perform, ItemCode::Ok, outcome);
    // An unlisted service, a refusal, a preview and an outcome without an animation say nothing.
    let script = incoming(
        WorldScript::new(OWN),
        122,
        [
            perform(2, 1),
            result(1, ServiceAction::Perform, ItemCode::Other, 0),
            result(1, ServiceAction::Preview, ItemCode::Ok, 1),
            perform(1, 3),
        ],
    );
    // A failure outcome speaks a failure line (key 2), twice in one tick only once.
    let script = incoming(script, 123, [perform(1, 2), perform(1, 2)]);
    // A success outcome speaks a success line (key 1).
    let script = incoming(script, 124, [perform(1, 1)]);
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "item_services",
            "[[row]]\nid=1\nkey='fixture_upgrade'\noutcomes=[\
             {id=1,key='done',colour=4294967295,animation='success'},\
             {id=2,key='broken',colour=4294967295,animation='failure'},\
             {id=3,key='kept',colour=4294967295,animation='none'}]\n\
             [[row]]\nid=2\nkey='fixture_repair'\noutcomes=[{id=1,key='done',colour=4294967295,animation='success'}]",
        );
        add_quest_table(
            content,
            "helper_messages",
            "
[[row]]
id=1
event='item_service'
key=1
speaker='popup'
text='fixture.goal'
time=3.0
priority=1
[[row]]
id=2
event='item_service'
key=2
speaker='popup'
text='fixture.title'
time=3.0
priority=1
",
        );
    });
    deliver(&mut front, &mut clock, 122);
    assert!(
        !visible(&front, "quest_popup"),
        "a refusal, a preview or a still outcome spoke"
    );
    deliver(&mut front, &mut clock, 123);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Field work");
    front.close_quest_popup();
    clock.run(&mut front);
    assert!(!visible(&front, "quest_popup"));
    deliver(&mut front, &mut clock, 124);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Bring supplies");
}

#[test]
fn t_nqp_049_tracker_titles_preserve_character_boundaries_and_font_pitch() {
    use cs_ui::text::TextMetrics;
    let source = audit_source(
        &[(
            "quest_tracker",
            "
[[root.children]]
kind='window'
id='bar_title'
rect=[0,0,330,20]
[[root.children]]
kind='window'
id='bar_list'
rect=[0,20,330,200]
[[root.children.children]]
kind='text'
id='txt_line'
rect=[0,0,300,38]
font={role='ui',size=12}
[[root.children.children]]
kind='button'
id='btn_line_title'
rect=[0,0,300,20]
[[root.children.children.children]]
kind='text'
id='label'
rect=[0,0,300,20]
font={role='ui',size=12}
",
        )],
        "[nqp.tracker]\ntitle_bytes=4",
    )
    .with(
        "strings/en/tracker.toml",
        "'tracker.extended'='abcédef'\n 'tracker.boundary'='abcdef'\n 'tracker.short'='abc'",
    );
    let records = (1..=3)
        .map(|quest| QuestRecord {
            quest,
            status: QuestStatus::Active,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        })
        .collect();
    let script = incoming(
        WorldScript::new(OWN),
        125,
        [ServerMessage::QuestList {
            part: 0,
            parts: 1,
            records,
        }],
    );
    let (mut front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "quests",
            "
[[row]]
id=1
title='tracker.extended'
[[row]]
id=2
title='tracker.boundary'
[[row]]
id=3
title='tracker.short'
",
        );
    });
    front
        .settings_store()
        .commit(
            "quests.tracked",
            toml::Value::Array([1, 2, 3].map(toml::Value::Integer).to_vec()),
        )
        .unwrap();
    deliver(&mut front, &mut clock, 125);
    let window = front.ui.windows.named_window("quest_tracker").unwrap();
    let tree = &front.ui.windows.window(window).unwrap().tree;
    let list = tree.find(["bar_list"]).unwrap();
    let template = tree.node(tree.find_from(list, ["txt_line"]).unwrap()).unwrap();
    let cs_formats::layout::NodeKind::Text(spec) = &template.kind else {
        panic!("tracker text template")
    };
    let font = spec.font.clone();
    let scale = tree.scale();
    let titles: Vec<_> = tree
        .node(list)
        .unwrap()
        .children()
        .iter()
        // Each title is a text template copy (Q-1799); the quests start folded, so only titles show.
        .filter_map(|&id| {
            let node = tree.node(id)?;
            let cs_formats::layout::NodeKind::Text(_) = node.kind else {
                return None;
            };
            (!node.hidden).then_some((node.text.as_deref()?, node.rect[1]))
        })
        .collect();
    assert_eq!(
        titles.iter().map(|row| row.0).collect::<Vec<_>>(),
        ["abcé...In progress", "abcd... In progress", "abc  In progress"]
    );
    let pitch = titles[1].1 - titles[0].1;
    assert_eq!(titles[2].1 - titles[1].1, pitch);
    let height = front
        .controls
        .text_metrics()
        .measure(&font, 1.0, " ")
        .line_height
        .round()
        .max(1.0) as i32;
    assert_eq!(pitch, scale.pixels(height + 1));
}

#[test]
fn t_nqp_025_each_shown_popup_plays_its_sound_once() {
    use cs_engine::{
        clock::FrameTime,
        frame::{FrameHost, FrameStep},
    };
    use cs_ui::{CursorShape, ImePurpose, UiEvent, UiPlatform};
    struct Probe {
        front: crate::FrontRuntime,
        sounds: Vec<String>,
    }
    struct Platform;
    impl UiPlatform for Platform {
        fn set_ime_allowed(&mut self, _: bool) {}
        fn set_ime_purpose(&mut self, _: ImePurpose) {}
        fn set_ime_cursor_area(&mut self, _: cs_formats::layout::Rect) {}
        fn clipboard_text(&mut self) -> Option<String> {
            None
        }
        fn set_clipboard_text(&mut self, _: &str) {}
        fn set_cursor_shape(&mut self, _: CursorShape) {}
    }
    impl FrameHost for Probe {
        fn step(&mut self, step: FrameStep, time: FrameTime) {
            if step == FrameStep::Ui {
                for event in self.front.run_ui(&mut Platform).events {
                    if let UiEvent::PlayUiOneShot { asset, .. } = event {
                        self.sounds.push(asset);
                    }
                }
            } else {
                self.front.step(step, time);
            }
        }
    }
    let mut popup = quest_popup("fixture.title", 78);
    if let ServerMessage::NpcDialog { sound, .. } = &mut popup {
        *sound = Some(2);
    }
    let source = audit_source(
        &[("quest_popup", POPUP_LAYOUT)],
        "[nqp.popup]\nfade=0.0\nmax_time_helper=0.2",
    );
    let script = incoming(WorldScript::new(OWN), 126, [snapshot()]);
    let script = incoming(script, 127, [popup]);
    let (front, mut clock, _) = crate::movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "[[row]]\nid=1\nevent='greeting'\nspeaker='popup'\ntext='fixture.goal'\ntime=3.0\nsound=1\npriority=1",
        );
    });
    let mut probe = Probe {
        front,
        sounds: Vec::new(),
    };
    for action in [126, 127] {
        probe.front.send_world(ClientMessage::Emote { action }).unwrap();
        clock.run(&mut probe);
    }
    assert_eq!(probe.sounds, ["audio/alert-a.flac"]);
    for _ in 0..12 {
        clock.run(&mut probe);
    }
    assert_eq!(probe.sounds, ["audio/alert-a.flac", "audio/alert-b.flac"]);
}
