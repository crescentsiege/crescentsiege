//! Drive the board, fortune, and seal through the merchant UI harness.

use super::*;
use cs_client::{
    front::messages::CharacterSummary,
    session::{
        m13::{
            FeatureWindow, FortuneCloseReason, SaleKind, SalePost, SealCandidate, SealMode, SealPlace,
            SealRecord, SealSkillPage,
        },
        messages::{ChatChannel, StatValue, TradeEntry, TradePartner, TradePhase, TradeSide},
    },
};

const BOARD: &str = "sale_board";
const EDIT: &str = "sale_board_edit";
const MEMO: &str = "sale_board_memo";
const PREVIEW: &str = "preview";
const FORTUNE: &str = "fortune";
const SEAL: &str = "char_seal";
const STAGING: &str = "char_seal_items";
const INFO: &str = "char_seal_info";
const SEALED_ITEM: u32 = 200;
const SEALED_SERIAL: u64 = 7_200;

fn extras_source() -> MemorySource {
    let mut source = source(false);
    let manifest = cs_profile::MANIFEST_ID;
    let text = String::from_utf8(source.read(manifest, 32768).unwrap()).unwrap();
    source.insert(
        manifest,
        text.replace(
            "'stalls_ui'",
            "'stalls_ui','boards','boards_ui','item_extras','item_extras_ui'",
        ),
    );
    source.insert(
        "profile/boards.toml",
        r#"
[sale_board]
page_rows=3
title_max=5
memo_max=7
gm_level=4
fees.sell=13
trade_fee=21
"#,
    );
    source.insert("profile/ui/boards.toml", "[blc.board]\nrows=3\nprice_digits=4");
    source.insert(
        "profile/item_extras.toml",
        "[char_seal]\nenabled=true\nseal_items=[100]\nsealed_items=[200]\nresult=200",
    );
    source.insert(
        "profile/ui/item_extras.toml",
        r#"
[ixc.cells.char_seal_items]
copy=['area_copy']
copy_counts=['text_count']

[ixc.cells.char_seal_info]
places=[{control='area_item',pos={area=1,index=2}}]
place_counts=[{control='text_item_count',pos={area=1,index=2}}]

[ixc.cells.preview]
entries=['first','wrong_kind','third']
entry_names=['name_first','name_second','name_third']
entry_texts=['description_first']

[ixc.preview]
tabs=[{tab=0,kind='item',sub_tabs=[{sub_tab=0},{sub_tab=1}]}]

[ixc.seal.info]
strings=[
    {control='text_character',text='ixc.fixture.character'},
    {control='text_points',text='ixc.fixture.points'},
]
page_labels=[
    {classes=[8],controls=['text_other_page','text_shared_page']},
    {classes=[7],controls=['text_matching_page','text_shared_page']},
]
"#,
    );
    let bindings = cs_profile::engine::controls::BINDINGS_FILE;
    let input = String::from_utf8(source.read(bindings, 32768).unwrap()).unwrap();
    source.insert(bindings, input.replace("hud.info_view", "window:inventory"));
    let items = String::from_utf8(source.read("profile/ui/items.toml", 32768).unwrap()).unwrap();
    source.insert(
        "profile/ui/items.toml",
        items
            .replace(
                "{kind='items_bag',role='inv',area='bag'},",
                "{kind='items_bag',role='inv',area='bag'},\n    {kind='items_worn',role='inv',area='worn'},\n    {kind='items_storage',role='storage'},",
            )
            .replace(
                "{text='{name}',style='title'},",
                "{text='{name}',style='title'},\n    {when='ctx = view',text='Sealed inventory item'},",
            ),
    );
    source.insert(
        "strings/en/ixc.toml",
        r#"
"ixc.seal.intro_text"="Choose a seal action"
"ixc.seal.confirm_seal_text"="Bind this seal?"
"ixc.seal.slot"="{name} / {level} / {class}"
"ixc.seal.empty"="Vacant"
"ixc.seal.text.sealed"="Seal bound"
"ixc.seal.confirm_unseal_text"="Release this seal?"
"ixc.seal.text.release_failed"="Release refused"
"ixc.fixture.character"="{name} / {level} / {race} / {class} / {money}"
"ixc.fixture.points"="{free_stat_points} / {free_skill_points} / {stat:focus} / {page:2} / [{page:3}] / [{stat:tempo}]"
"ixc.fixture.race"="Fixture Race"
"ixc.fixture.class"="Fixture Class"
"ixc.fortune.greeting_text"="Welcome, {name}"
"ixc.preview.page"="Page {page} of {pages}"
"ixc.fixture.preview_first"="First entry"
"ixc.fixture.preview_second"="Second entry"
"ixc.fixture.preview_third"="Third entry"
"ixc.fixture.preview_fourth"="Fourth entry"
"ixc.fixture.preview_text"="Sample description"
"#,
    );
    source.insert(
        "strings/en/board.toml",
        r#"
"board.sale.page"="{page} / {pages}"
"board.sale.price"="{price:int}"
"board.sale.confirm_register.sell"="Post for {fee} coins?"
"board.sale.confirm_trade"="Ask {name} to trade for {fee} coins?"
"board.sale.trade_sent"="Trade sent to {name}"
"#,
    );
    let mut merchant = String::from_utf8(source.read("strings/en/merchant.toml", 32768).unwrap()).unwrap();
    merchant.push_str(
        "\n\"merchant.fortune_title\"='Synthetic result'\n\"merchant.fortune_lines\"='First result line'\n",
    );
    source.insert("strings/en/merchant.toml", merchant);
    let mut strings = String::from_utf8(source.read("strings/en/items.toml", 32768).unwrap()).unwrap();
    strings.push_str("\n\"items.fortune.used\"='Already drawn today'\n");
    source.insert("strings/en/items.toml", strings);

    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    let text = "kind='text'\nfont={role='default',size=12}";
    let button = "kind='button'";
    let image = "kind='image'";
    register(
        &mut source,
        &mut registry,
        INFO,
        "[]",
        "[0,0,310,150]",
        &[
            ("text_character", "[10,10,230,30]", text),
            ("text_points", "[10,35,230,55]", text),
            ("text_matching_page", "[10,60,100,80]", text),
            ("text_other_page", "[110,60,200,80]", text),
            ("text_shared_page", "[210,60,300,80]", text),
            ("area_item", "[10,90,40,120]", "kind='area'\narea_kind=0"),
            ("text_item_count", "[10,120,40,140]", text),
            ("btn_close", "[245,5,300,30]", button),
        ],
    );
    register(
        &mut source,
        &mut registry,
        "storage",
        "[]",
        "[0,0,180,100]",
        &[("store0", "[5,40,25,60]", "kind='area'\narea_kind='items_storage'")],
    );
    register(
        &mut source,
        &mut registry,
        BOARD,
        "[]",
        "[0,0,355,170]",
        &[
            ("text_00", "[10,30,65,50]", text),
            ("text_01", "[10,52,65,72]", text),
            ("text_03", "[70,30,140,50]", text),
            ("text_06", "[145,30,200,50]", text),
            ("string_page", "[10,80,90,96]", text),
            ("btn_exit", "[260,108,320,130]", button),
            ("btn_register", "[245,8,335,28]", button),
            ("btn_remove", "[245,30,335,50]", button),
            ("btn_trade", "[245,52,335,72]", button),
            ("btn_whisper", "[245,74,335,94]", button),
            ("btn_refresh", "[230,96,250,116]", button),
            ("img_title_sell", "[5,5,85,20]", image),
        ],
    );
    let entry = "kind='entry'\nfont={role='default',size=12}";
    register(
        &mut source,
        &mut registry,
        EDIT,
        "[]",
        "[0,0,195,95]",
        &[
            ("edit_memo", "[8,42,153,62]", entry),
            ("edit_title", "[8,2,153,22]", entry),
            ("edit_price", "[8,22,153,42]", entry),
            ("btn_ok", "[8,67,75,90]", button),
            ("btn_cancel", "[90,67,155,90]", button),
        ],
    );
    register(
        &mut source,
        &mut registry,
        MEMO,
        "[]",
        "[0,0,140,70]",
        &[
            ("text_memo", "[8,5,130,30]", text),
            ("btn_close", "[50,40,120,62]", button),
        ],
    );
    let area = "kind='area'\narea_kind=0";
    let authored = "kind='text'\nfont={role='default',size=12}\ntext={literal='Stale fixture text'}";
    register(
        &mut source,
        &mut registry,
        PREVIEW,
        "[]",
        "[0,0,220,140]",
        &[
            ("first", "[5,5,45,45]", area),
            ("wrong_kind", "[50,5,90,45]", text),
            ("third", "[95,5,135,45]", area),
            ("name_first", "[5,50,45,70]", authored),
            ("name_second", "[50,50,90,70]", authored),
            ("name_third", "[95,50,135,70]", authored),
            ("description_first", "[5,75,45,95]", authored),
            ("text_page", "[5,105,90,125]", authored),
            ("btn_prev", "[100,105,130,125]", button),
            ("btn_next", "[135,105,165,125]", button),
            ("btn_close", "[170,105,210,125]", button),
            ("btn_subtab_0", "[150,5,180,30]", button),
            ("btn_subtab_1", "[185,5,215,30]", button),
        ],
    );
    register(
        &mut source,
        &mut registry,
        STAGING,
        "[]",
        "[0,0,210,125]",
        &[
            ("area_copy", "[10,30,40,60]", "kind='area'\narea_kind=0"),
            ("area_input", "[65,30,95,60]", "kind='area'\narea_kind=0"),
            ("text_count", "[10,65,40,83]", text),
            ("text_money", "[60,65,115,83]", text),
            ("btn_ok", "[135,70,200,97]", button),
        ],
    );
    for name in [FORTUNE, SEAL] {
        let asset = format!("ui/merchant/{name}.cslayout");
        registry.push_str(&format!("[{name}]\nlayout='{asset}'\nplace='centre'\n"));
        let mut children = String::new();
        let mut group = |group: &str, nodes: &[(&str, &str, &str)]| {
            children.push_str(&node("root.children", group, "[0,0,220,130]", "kind='window'"));
            for &(id, rect, spec) in nodes {
                children.push_str(&node("root.children.children", id, rect, spec));
                if id.starts_with("btn_slot_") {
                    children.push_str(&node("root.children.children.children", "caption", rect, text));
                }
            }
        };
        if name == FORTUNE {
            group(
                "base_pick",
                &[
                    ("btn_card_0", "[10,20,45,60]", button),
                    ("btn_card_1", "[55,20,90,60]", button),
                    ("btn_card_2", "[100,20,135,60]", button),
                    (
                        "str_hint",
                        "[10,5,130,19]",
                        "kind='text'\nfont={role='default',size=12}\ntext={literal='Choose a card'}",
                    ),
                ],
            );
            group(
                "base_card",
                &[
                    ("str_greeting", "[10,75,130,95]", text),
                    ("img_card_flying", "[90,20,125,60]", image),
                ],
            );
            group(
                "base_result",
                &[
                    ("img_card", "[90,20,125,60]", image),
                    ("str_title", "[10,50,135,75]", text),
                    ("str_line_0", "[10,75,135,95]", text),
                    ("img_star_0", "[145,38,170,58]", image),
                ],
            );
            children.push_str(&node("root.children", "btn_ok", "[150,72,205,95]", button));
            children.push_str(&node("root.children", "btn_close", "[150,5,205,26]", button));
        } else {
            group(
                "base_start",
                &[
                    ("text_intro", "[8,5,135,23]", text),
                    ("btn_seal", "[10,25,70,49]", button),
                    ("btn_unseal", "[90,25,145,49]", button),
                ],
            );
            group(
                "base_pick",
                &[
                    ("btn_slot_0", "[10,20,115,44]", button),
                    ("btn_slot_4", "[10,50,115,74]", button),
                    ("btn_slot_6", "[10,80,115,104]", button),
                    ("btn_slot_9", "[10,108,115,130]", button),
                    ("btn_ok", "[135,70,200,97]", button),
                ],
            );
            group(
                "base_code",
                &[
                    (
                        "edit_code",
                        "[10,30,120,54]",
                        "kind='entry'\nfont={role='default',size=12}",
                    ),
                    ("btn_confirm", "[135,70,200,97]", button),
                ],
            );
            group(
                "base_release",
                &[
                    ("btn_slot_0", "[10,20,115,44]", button),
                    ("btn_slot_6", "[10,50,115,74]", button),
                    ("btn_ok", "[135,70,200,97]", button),
                ],
            );
        }
        source.insert(
            asset,
            layout::write(&layout_source("[0,0,220,130]", &children)).unwrap(),
        );
    }
    source.insert(layout::registry::ASSET_ID, registry);
    companion_table(
        &mut source,
        "npc_menus",
        r#"
[[row]]
id=21
choices=[{control='choose', action='sale_board', arg=1}]
[[row]]
id=22
choices=[{control='choose', action='fortune'}]
[[row]]
id=23
choices=[{control='choose', action='char_seal'}]
"#,
    );
    source
}

fn setup(script: WorldScript, number: u16) -> (FrontRuntime, FrameLoop, Recording) {
    let script = on(
        script,
        ClientMessage::Emote { action: number },
        vec![menu(number)],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &extras_source(), |content| {
        fixture_tables(content);
        content.tables.insert(
            "classes".into(),
            fixture_entity_table(
                "column=[{name='id',type='u32',key=true},{name='name',type='text'}]",
                vec![
                    RowInput::new(())
                        .with("id", 1_u32)
                        .with("name", "ixc.fixture.class"),
                ],
            ),
        );
        content.tables.insert("fortunes".into(), fixture_entity_table(
            "[[column]]\nname='id'\ntype='u32'\nkey=true\n[[column]]\nname='card'\ntype='u8'\n[[column]]\nname='title'\ntype='text'\n[[column]]\nname='text'\ntype='text'\n[[column]]\nname='stars'\ntype='u8'",
            vec![RowInput::new(()).with("id", 3u32).with("card", 1u32).with("title", "merchant.fortune_title")
                .with("text", "merchant.fortune_lines").with("stars", 1u32)],
        ));
        content.tables.insert("fortune_cards".into(), fixture_entity_table(
            "[[column]]\nname='card'\ntype='u32'\nkey=true\n[[column]]\nname='picture'\ntype='asset'\nkinds=['texture']",
            vec![RowInput::new(()).with("card", 1u32).with("picture", "textures/synthetic_card.ktx2")],
        ));
    });
    frames(&mut front, &mut clock, 4);
    send_signal(&mut front, &mut clock, number);
    assert!(shown(&front, "npc_menu"));
    (front, clock, recording)
}

fn menu(number: u16) -> ServerMessage {
    ServerMessage::NpcMenu {
        npc: OTHER,
        menu: number,
        mall_shown: None,
    }
}

fn choose(number: u16) -> ClientMessage {
    ClientMessage::NpcMenuChoice {
        npc: OTHER,
        menu: number,
        choice: 0,
    }
}

fn panel_point(front: &FrontRuntime, window: &str, path: &str) -> CursorPosition {
    let node = front.hud().unwrap().m13_control(window, path).unwrap();
    let [l, t, r, b] = window_tree(front, window).node(node).unwrap().rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn panel_click(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, path: &str) {
    click_at(front, clock, panel_point(front, window, path), MouseButton::Left);
}

fn panel_shown(front: &FrontRuntime, window: &str, path: &[&str]) -> bool {
    let tree = window_tree(front, window);
    tree.is_visible(tree.find(path.iter().copied()).unwrap())
}

#[test]
fn t_ixc_09_empty_preview_clears_entries_and_stays_on_page_one() {
    for configured_slots in [true, false] {
        let mut source = extras_source();
        let settings = "profile/ui/item_extras.toml";
        let profile = String::from_utf8(source.read(settings, 32768).unwrap()).unwrap();
        if !configured_slots {
            source.insert(
                settings,
                profile.replace("entries=['first','wrong_kind','third']", "entries=[]"),
            );
        }
        let script = on(
            WorldScript::new(OWN),
            ClientMessage::Emote { action: 41 },
            vec![ServerMessage::FeatureOpen {
                window: FeatureWindow::Preview,
                npc: None,
                arg: 0,
            }],
        );
        let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
            fixture_tables(content);
            content.tables.insert(
                "preview_items".into(),
                fixture_entity_table(
                    r#"
column=[
    {name='id',type='u32',key=true},
    {name='tab',type='u8'},
    {name='sub_tab',type='u8'},
    {name='order',type='u16'},
    {name='item',type='u32'},
    {name='name',type='text'},
    {name='text',type='text',nullable=true},
    {name='races',type='list<u16>',max_items=32,default=[]},
    {name='nations',type='list<u8>',max_items=8,default=[]},
]
"#,
                    [
                        (1, 12, "ixc.fixture.preview_fourth"),
                        (6, 10, "ixc.fixture.preview_third"),
                        (5, 10, "ixc.fixture.preview_second"),
                        (4, 9, "ixc.fixture.preview_first"),
                    ]
                    .into_iter()
                    .map(|(id, order, label)| {
                        let row = RowInput::new(())
                            .with("id", id as u32)
                            .with("tab", 0_u32)
                            .with("sub_tab", 1_u32)
                            .with("item", 100_u32)
                            .with("order", order as u32)
                            .with("name", label);
                        if id == 4 {
                            row.with("text", "ixc.fixture.preview_text")
                        } else {
                            row
                        }
                    })
                    .collect(),
                ),
            );
        });
        send_signal(&mut front, &mut clock, 41);
        assert!(shown(&front, PREVIEW));
        assert_eq!(value(&front, PREVIEW, "text_page"), "Page 1 of 1");
        for control in ["name_first", "name_second", "name_third", "description_first"] {
            assert_eq!(value(&front, PREVIEW, control), "");
        }
        assert_eq!(asset_count(&mut front), 0);
        for button in ["btn_prev", "btn_next"] {
            ui_click(&mut front, &mut clock, PREVIEW, button);
            assert_eq!(value(&front, PREVIEW, "text_page"), "Page 1 of 1");
        }
        ui_click(&mut front, &mut clock, PREVIEW, "btn_subtab_1");
        if configured_slots {
            assert_eq!(value(&front, PREVIEW, "text_page"), "Page 1 of 2");
            assert_eq!(value(&front, PREVIEW, "name_first"), "First entry");
            assert_eq!(value(&front, PREVIEW, "name_second"), "Second entry");
            assert_eq!(value(&front, PREVIEW, "name_third"), "Third entry");
            assert_eq!(value(&front, PREVIEW, "description_first"), "Sample description");
            assert_eq!(asset_count(&mut front), 2);
            ui_click(&mut front, &mut clock, PREVIEW, "btn_next");
            assert_eq!(value(&front, PREVIEW, "text_page"), "Page 2 of 2");
            assert_eq!(value(&front, PREVIEW, "name_first"), "Fourth entry");
            assert_eq!(value(&front, PREVIEW, "name_second"), "");
            assert_eq!(value(&front, PREVIEW, "description_first"), "");
            assert_eq!(asset_count(&mut front), 1);
        } else {
            assert_eq!(value(&front, PREVIEW, "text_page"), "Page 1 of 1");
            assert_eq!(value(&front, PREVIEW, "name_first"), "");
            assert_eq!(asset_count(&mut front), 0);
        }
        ui_click(&mut front, &mut clock, PREVIEW, "btn_subtab_0");
        assert_eq!(value(&front, PREVIEW, "text_page"), "Page 1 of 1");
        assert_eq!(value(&front, PREVIEW, "name_first"), "");
        assert_eq!(asset_count(&mut front), 0);
        assert!(sent(&recording).is_empty());
    }
}

fn preview_model_source(confirm: bool) -> MemorySource {
    use cs_formats::table::{NoResolver, TableBuilder};

    let mut source = extras_source();
    let settings = "profile/ui/item_extras.toml";
    let profile = String::from_utf8(source.read(settings, 32768).unwrap()).unwrap();
    let mut preview = String::from(
        r#"
tabs=[{tab=0,kind='item',sub_tabs=[{sub_tab=0}]},{tab=1,kind='form'}]
tab_layout='ui/merchant/preview_tabs.cslayout'
start_angle=22.5
turn_speed=60
height=3
light={position=[1,4,8],colour=0xff8090a0,attenuation=2,range=50}
"#,
    );
    if confirm {
        preview.push_str("store_action={action='emote',arg=67,confirm='ixc.fixture.store_confirm'}\n");
    }
    source.insert(
        settings,
        profile
            .replace(
                "tabs=[{tab=0,kind='item',sub_tabs=[{sub_tab=0},{sub_tab=1}]}]",
                &preview,
            )
            .replace("'wrong_kind'", "'middle'"),
    );
    let strings = "strings/en/ixc.toml";
    let mut text = String::from_utf8(source.read(strings, 32768).unwrap()).unwrap();
    text.push_str("\n\"ixc.fixture.store_confirm\"='Open the fixture store?'\n");
    source.insert(strings, text);
    let registry_id = layout::registry::ASSET_ID;
    let mut registry = String::from_utf8(source.read(registry_id, 32768).unwrap()).unwrap();
    register(
        &mut source,
        &mut registry,
        "preview_tabs",
        "[]",
        "[0,0,135,25]",
        &[
            ("btn_tab_0", "[0,0,65,25]", "kind='button'"),
            ("btn_tab_1", "[70,0,135,25]", "kind='button'"),
        ],
    );
    source.insert(registry_id, registry);
    let layout_id = "ui/merchant/preview.cslayout";
    let original = layout::read(&source.read(layout_id, 32768).unwrap()).unwrap();
    let extra: String = [
        ("area_model", "[45,71,142,100]", "kind='area'\narea_kind=0"),
        ("middle", "[50,27,90,45]", "kind='area'\narea_kind=0"),
        ("btn_left", "[145,36,178,55]", "kind='button'"),
        ("btn_right", "[180,36,215,55]", "kind='button'"),
        ("btn_reset", "[145,57,215,76]", "kind='button'"),
        ("btn_store", "[145,79,215,101]", "kind='button'"),
    ]
    .into_iter()
    .map(|(id, rect, kind)| node("root.children", id, rect, kind))
    .collect();
    let mut layout = original;
    layout
        .root
        .children
        .extend(layout_source("[0,0,220,140]", &extra).root.children);
    // Move the cells below the attached tab strip.
    for child in &mut layout.root.children {
        if matches!(child.id.as_str(), "first" | "wrong_kind" | "third") {
            child.rect[1] = 27;
        }
    }
    source.insert(layout_id, layout::write(&layout).unwrap());

    let engine = engine_tables().unwrap();
    let mut table = |name, rows: Vec<_>| {
        let mut builder = TableBuilder::new(engine.get(name).unwrap());
        for row in rows {
            assert!(builder.push_row(row));
        }
        source.insert(
            cs_profile::compiled_table_id(name),
            builder.finish(&NoResolver).unwrap().bytes(),
        );
    };
    let row = |id: u32| RowInput::new(()).with("id", id);
    table(
        "looks",
        vec![
            row(0)
                .with("character", "model/base.cschar")
                .with("body", 1_u32)
                .with("face_pattern", "model/face_{nn}.glb")
                .with("hair_pattern", "model/hair_{nn}.glb"),
            row(1).with("character", "model/form.cschar").with("body", 2_u32),
        ],
    );
    table(
        "equipment_slots",
        vec![
            row(0).with("key", "hand_r").with("role", "right_hand"),
            row(1).with("key", "hand_l").with("role", "left_hand"),
            row(2)
                .with("key", "top")
                .with("role", "body")
                .with("part_slot", "upper"),
            row(3)
                .with("key", "bottom")
                .with("role", "body")
                .with("part_slot", "lower"),
        ],
    );
    table(
        "items",
        [(100, 2), (101, 3), (102, 2), (103, 0), (104, 1), (105, 3)]
            .into_iter()
            .map(|(id, slot)| {
                row(id)
                    .with("name", "ixc.fixture.preview_first")
                    .with("model", id)
                    .with("slots", vec![slot as u32])
            })
            .collect(),
    );
    table(
        "item_looks",
        vec![
            row(100)
                .with("model", 100_u32)
                .with("body", 1_u32)
                .with("part", "model/top.glb"),
            row(101).with("model", 101_u32).with("part", "model/bottom.glb"),
            row(102)
                .with("model", 102_u32)
                .with("body", 2_u32)
                .with("part", "model/other_top.glb"),
            row(103)
                .with("model", 103_u32)
                .with("body", 2_u32)
                .with("plug", "model/right.csplug"),
            row(104)
                .with("model", 104_u32)
                .with("body", 2_u32)
                .with("plug", "model/left.csplug"),
            row(105)
                .with("model", 105_u32)
                .with("body", 1_u32)
                .with("part", "model/worn.glb"),
        ],
    );
    table(
        "forms",
        vec![
            row(5)
                .with("look", 1_u32)
                .with("scale", 1.5_f32)
                .with("grow_from", 0.5_f32)
                .with("grow_rate", 1.0_f32)
                .with("right_hand", 103_u32)
                .with("left_hand", 104_u32),
        ],
    );
    let entry = |id, tab| {
        row(id)
            .with("tab", tab)
            .with("sub_tab", 0_u32)
            .with("order", 0_u32)
            .with("name", "ixc.fixture.preview_first")
    };
    table(
        "preview_items",
        vec![
            entry(1, 0_u32)
                .with("item", 100_u32)
                .with("with", vec![101_u32, 102]),
            entry(2, 0_u32).with("item", 105_u32).with("races", vec![2_u32]),
            entry(3, 0_u32).with("item", 102_u32),
            entry(4, 0_u32).with("item", 100_u32).with("nations", vec![2_u32]),
            entry(5, 0_u32).with("item", 105_u32),
            entry(6, 1_u32).with("form", 5_u32),
        ],
    );
    source
}

#[test]
fn t_ixc_025_preview_model_turning_reset_and_store_action() {
    use cs_client::items::preview::ITEM_TEXTURE;
    use cs_formats::character::{
        Joint, JointTransform,
        descriptor::Character,
        skeleton::{IDENTITY, Skeleton},
    };

    let open = |arg| ServerMessage::FeatureOpen {
        window: FeatureWindow::Preview,
        npc: None,
        arg,
    };
    let mut script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 41 },
        vec![
            ServerMessage::EntityLooks {
                id: OWN,
                appearance: vec![7, 9],
                equipment: vec![cs_client::session::messages::EquippedItem { slot: 3, item: 105 }],
                form: 0,
                wear: None,
            },
            open(0),
        ],
    );
    script = on(script, ClientMessage::Emote { action: 42 }, vec![open(1)]);
    let (mut front, mut clock, recording) =
        movement_session_from(script, &preview_model_source(true), |_| {});
    send_signal(&mut front, &mut clock, 41);
    let mut base = Character::new("model/base.glb", "model/motion.glb", "model/motion.csclips");
    base.scale = [1.0, 2.0, 1.0];
    base.parts.insert("upper".into(), "model/base_top.glb".into());
    base.parts.insert("lower".into(), "model/base_bottom.glb".into());
    let mut form = Character::new("model/form.glb", "model/motion.glb", "model/motion.csclips");
    form.parts.insert("upper".into(), "model/form_top.glb".into());
    let mut inverse_bind = IDENTITY;
    inverse_bind[13] = -1.0;
    let skeleton = Skeleton::new(
        [("root", None, IDENTITY), ("top", Some(0), inverse_bind)]
            .into_iter()
            .map(|(name, parent, inverse_bind)| Joint {
                name: Some(name.into()),
                parent,
                rest: JointTransform::default(),
                inverse_bind,
                scale_in_parent_space: false,
            })
            .collect(),
    )
    .unwrap();
    let model = |front: &FrontRuntime, descriptor: &Character| {
        let request = front.item_preview().unwrap();
        let outfit = request
            .dressing
            .outfit(
                front.content.item_preview_catalog().unwrap(),
                descriptor,
                &skeleton,
            )
            .unwrap();
        let scale = request
            .dressing
            .portrait_scale(request.portrait.unwrap(), skeleton.height(base.scale[1]));
        (outfit, scale)
    };
    let angle = |front: &FrontRuntime, expected: f32| {
        assert!((front.item_preview().unwrap().angle.to_degrees() - expected).abs() < 0.001);
    };
    let (base_outfit, scale) = model(&front, &base);
    assert_eq!(base_outfit.parts["upper"], "model/base_top.glb");
    assert_eq!(base_outfit.parts["lower"], "model/base_bottom.glb");
    assert_eq!(base_outfit.parts["face"], "model/face_07.glb");
    assert_eq!(base_outfit.parts["hair"], "model/hair_09.glb");
    assert_eq!(scale, 1.5);
    angle(&front, 22.5);
    let request = front.item_preview().unwrap();
    let light = request.portrait.unwrap().light;
    assert_eq!(light.position, [1.0, 4.0, 8.0]);
    assert_eq!(light.range, 50.0);
    assert_eq!(light.attenuation, 2.0);
    assert_eq!(light.colour, 0xff80_90a0);
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    assert!(
        draw.quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some(ITEM_TEXTURE)
                && quad.rect == request.rect.map(|value| value as f32))
    );

    assert_eq!(value(&front, PREVIEW, "name_first"), "First entry");
    let entry_point = point(&front, PREVIEW, "first");
    let owner = cs_client::items::core::window_at(&front.ui.windows, entry_point, |_| true).unwrap();
    assert_eq!(front.ui.windows.window(owner).unwrap().name(), PREVIEW);
    click_at(&mut front, &mut clock, entry_point, MouseButton::Left);
    let (worn, _) = model(&front, &base);
    assert_eq!(worn.parts["upper"], "model/top.glb");
    assert_eq!(worn.parts["lower"], "model/bottom.glb");
    assert_eq!(worn.parts["face"], base_outfit.parts["face"]);
    ui_click(&mut front, &mut clock, PREVIEW, "middle");
    assert_eq!(model(&front, &base).0, worn);
    ui_click(&mut front, &mut clock, PREVIEW, "third");
    let (replaced, _) = model(&front, &base);
    assert_eq!(replaced.parts["upper"], worn.parts["upper"]);
    assert_eq!(replaced.parts["lower"], "model/worn.glb");

    ui_click(&mut front, &mut clock, "preview_tabs", "btn_tab_1");
    ui_click(&mut front, &mut clock, PREVIEW, "first");
    let (transformed, scale) = model(&front, &form);
    assert_eq!(transformed.character, "model/form.cschar");
    assert_eq!(transformed.parts, form.parts);
    assert_eq!(transformed.plugs["right"].asset, "model/right.csplug");
    assert_eq!(transformed.plugs["left"].asset, "model/left.csplug");
    assert_eq!(scale, 2.25);
    ui_click(&mut front, &mut clock, "preview_tabs", "btn_tab_0");
    ui_click(&mut front, &mut clock, PREVIEW, "third");
    let (after_form, scale) = model(&front, &base);
    assert_eq!(after_form.parts["upper"], base_outfit.parts["upper"]);
    assert_eq!(after_form.parts["lower"], "model/worn.glb");
    assert_eq!(scale, 1.5);

    for (button, steps, expected) in [("btn_left", 10, -7.5), ("btn_right", 5, 7.5)] {
        let position = point(&front, PREVIEW, button);
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Pressed,
            position,
        );
        frames(&mut front, &mut clock, steps);
        angle(&front, expected);
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Released,
            position,
        );
        frames(&mut front, &mut clock, steps);
        angle(&front, expected);
    }
    ui_click(&mut front, &mut clock, PREVIEW, "btn_reset");
    assert_eq!(model(&front, &base), (base_outfit.clone(), 1.5));
    angle(&front, 7.5);
    ui_click(&mut front, &mut clock, PREVIEW, "btn_close");
    assert!(front.item_preview().is_none());
    send_signal(&mut front, &mut clock, 42);
    angle(&front, 22.5);
    assert_eq!(model(&front, &base), (base_outfit, 1.5));

    let store_requests = || {
        recording
            .messages()
            .into_iter()
            .filter(|entry| entry.message == (ClientMessage::Emote { action: 67 }))
            .count()
    };
    for (response, count) in [(BoxAnswer::No, 0), (BoxAnswer::Yes, 1)] {
        ui_click(&mut front, &mut clock, PREVIEW, "btn_store");
        assert_eq!(box_text(&front), "Open the fixture store?");
        assert_eq!(store_requests(), 0);
        answer(&mut front, &mut clock, response);
        assert_eq!(store_requests(), count);
    }
    assert!(sent(&recording).is_empty());

    let script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 41 },
        vec![open(0)],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &preview_model_source(false), |_| {});
    send_signal(&mut front, &mut clock, 41);
    assert!(!panel_shown(&front, PREVIEW, &["btn_store"]));
}

// IXC-025, LAY-002, Q-1646: the preview window's model shows exactly over `area_model`, at that area's place in the
// layout's drawing order: a layout image before the area draws under it, one after the area draws over it.
#[test]
fn t_ixc_025_preview_model_keeps_its_area_and_place_in_the_drawing_order() {
    use cs_client::items::preview::ITEM_TEXTURE;
    const BACK: &str = "texture/fixture-preview-back.ktx2";
    const FRAME: &str = "texture/fixture-preview-frame.ktx2";
    let mut source = preview_model_source(false);
    let layout_id = "ui/merchant/preview.cslayout";
    let mut window = layout::read(&source.read(layout_id, 32768).unwrap()).unwrap();
    let image = |id: &str, rect: &str, texture: &str| {
        let children = node(
            "root.children",
            id,
            rect,
            &format!("kind='image'\ntexture='{texture}'"),
        );
        layout_source("[0,0,220,140]", &children).root.children.remove(0)
    };
    let at = window
        .root
        .children
        .iter()
        .position(|child| child.id == "area_model")
        .unwrap();
    window
        .root
        .children
        .insert(at + 1, image("img_frame", "[40,65,100,90]", FRAME));
    window
        .root
        .children
        .insert(at, image("img_back", "[0,0,220,140]", BACK));
    source.insert(layout_id, layout::write(&window).unwrap());
    let script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 41 },
        vec![ServerMessage::FeatureOpen {
            window: FeatureWindow::Preview,
            npc: None,
            arg: 0,
        }],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
    send_signal(&mut front, &mut clock, 41);
    let area = window_tree(&front, PREVIEW)
        .node(control(&front, PREVIEW, "area_model"))
        .unwrap()
        .rect;
    assert_eq!(front.item_preview().map(|request| request.rect), Some(area));
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    let index = |asset: &str| {
        let found: Vec<_> = (0..draw.quads.len())
            .filter(|&index| draw.quads[index].texture.asset_id() == Some(asset))
            .collect();
        let [index] = found[..] else {
            panic!("one {asset} quad, not {found:?}");
        };
        index
    };
    let model = index(ITEM_TEXTURE);
    // The model is shown whole over its area and nowhere else.
    assert_eq!(draw.quads[model].rect, area.map(|n| n as f32));
    assert_eq!(draw.quads[model].uv, [0.0, 0.0, 1.0, 1.0]);
    assert!(index(BACK) < model);
    assert!(model < index(FRAME));
}

#[test]
fn t_blc_03_sale_board_npc_menu_renders_posted_rows_and_outline() {
    let script = on(
        WorldScript::new(OWN),
        choose(21),
        vec![ServerMessage::SaleBoardList {
            kind: SaleKind::Sell,
            page: 0,
            pages: 1,
            total: 1,
            open: true,
            npc: Some(OTHER),
            posts: vec![SalePost {
                post: 7,
                owner: 10,
                name: "Fixture Seller".into(),
                title: "Sample Lot".into(),
                memo: "A sample".into(),
                price: 50,
            }],
        }],
    );
    let (mut front, mut clock, recording) = setup(script, 21);
    assert!(shown(&front, "npc_menu"));
    ui_click(&mut front, &mut clock, "npc_menu", "choose");
    assert!(shown(&front, BOARD));
    assert!(!shown(&front, "npc_menu"));
    assert_eq!(value(&front, BOARD, "text_00"), "Fixture Seller");
    assert_eq!(value(&front, BOARD, "text_03"), "Sample Lot");
    assert_eq!(value(&front, BOARD, "text_06"), "50");
    assert_eq!(value(&front, BOARD, "string_page"), "1 / 1");
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    assert_eq!(
        draw.quads
            .iter()
            .filter(|quad| quad.colour == 0xff00ff00 && quad.texture == UiTexture::Solid)
            .count(),
        4
    );
    ui_click(&mut front, &mut clock, BOARD, "btn_exit");
    assert!(!shown(&front, BOARD));
    assert!(recording.requests().iter().any(|entry| matches!(
        entry.request,
        WorldRequest::World(ClientMessage::NpcWindowClose {
            npc: OTHER,
            window: NpcWindow::SaleBoard,
            ..
        })
    )));
}

fn board_list(posts: &[(u32, u64, &str)]) -> ServerMessage {
    ServerMessage::SaleBoardList {
        kind: SaleKind::Sell,
        page: 0,
        pages: 1,
        total: posts.len() as u16,
        open: true,
        npc: None,
        posts: posts
            .iter()
            .map(|&(post, owner, name)| SalePost {
                post,
                owner,
                name: name.into(),
                title: "Sample lot".into(),
                memo: "Sample memo".into(),
                price: 7,
            })
            .collect(),
    }
}

fn board_text_input(front: &mut FrontRuntime, clock: &mut FrameLoop, text: &str) {
    front.queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    clock.run(front);
}

// UIS-023 (Q-2473), BLC-002: the post dialog is a child dialog of the board. With the board `hides_others` it opens
// over it, in front with focus, while the board stays open; hiding the board hides the dialog too, and it answers
// nothing (no post goes out).
#[test]
fn uis_023_q2473_the_post_dialog_keeps_its_hiding_board_and_hides_with_it() {
    let script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 42 },
        vec![board_list(&[(8, 43, "Other seller")])],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &extras_source(), fixture_tables);
    send_signal(&mut front, &mut clock, 42);
    assert!(shown(&front, BOARD));
    let [board, edit] = [BOARD, EDIT].map(|name| front.ui.windows.named_window(name).unwrap());
    front
        .ui
        .windows
        .add_layout_style(board, layout::WindowStyle::HidesOthers);
    ui_click(&mut front, &mut clock, BOARD, "btn_register");
    assert_eq!(box_text(&front), "Post for 13 coins?");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert!(shown(&front, EDIT));
    assert!(shown(&front, BOARD), "the board stays under its post dialog");
    let order: Vec<_> = front.ui.windows.visible().map(|(id, _)| id).collect();
    let at = |id| order.iter().position(|&shown| shown == id);
    assert!(at(edit) < at(board));
    assert_eq!(front.ui.windows.focused(), Some(edit));
    front.ui.windows.hide(board);
    frames(&mut front, &mut clock, 3);
    assert!(!shown(&front, EDIT));
    named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    frames(&mut front, &mut clock, 3);
    assert!(
        !sent(&recording)
            .iter()
            .any(|message| matches!(message, M::SaleBoardRegister { .. }))
    );
}

// T-UIS-07 (UIS-023, Q-2484), BLC-002: the post dialog is the board's attached popup: clicks on the board leave it
// in front with focus, typed text goes into its title and no key binding runs, its Cancel closes it and posts
// nothing, and the board's exit button works afterwards.
#[test]
fn t_uis_07_q2484_the_post_dialog_takes_the_boards_clicks_and_keys() {
    let script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 42 },
        vec![board_list(&[(8, 43, "Other seller")])],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &extras_source(), fixture_tables);
    send_signal(&mut front, &mut clock, 42);
    ui_click(&mut front, &mut clock, BOARD, "btn_register");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert!(shown(&front, EDIT));
    let child = crate::child_dialogs::ChildDialog {
        dialog: EDIT,
        owner: BOARD,
        entry: Some((control(&front, EDIT, "edit_title"), "hi")),
        cancel: control(&front, EDIT, "btn_cancel"),
        close: Some(control(&front, BOARD, "btn_exit")),
    };
    crate::child_dialogs::check(&mut front, &mut clock, &child);
    frames(&mut front, &mut clock, 3);
    assert!(
        !sent(&recording)
            .iter()
            .any(|message| matches!(message, M::SaleBoardRegister { .. }))
    );
}

#[test]
fn t_blc_02_register_limits_focus_and_refusal_messages() {
    use std::fmt::Write;

    // BLC-018's mapped replies for the refusals in BLS-004 through BLS-006.
    let register = [ItemCode::NotAllowed, ItemCode::NoSpace, ItemCode::NotEnoughMoney];
    let remove = [ItemCode::Stale, ItemCode::NotAllowed];
    let trade = [
        ItemCode::Stale,
        ItemCode::NotAllowed,
        ItemCode::Unavailable,
        ItemCode::PriceChanged,
        ItemCode::NotEnoughMoney,
        ItemCode::Busy,
    ];
    let mut fixture = extras_source();
    let mut profile = "[blc.board]\nrows=3\nprice_digits=4\n".to_owned();
    let mut strings = r#"
"board.sale.confirm_register.sell"="Post for {fee} coins?"
"board.sale.confirm_trade"="Ask {name} to trade for {fee} coins?"
"board.detail"="Refusal detail {count}"
"#
    .to_owned();
    let mut script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 42 },
        vec![board_list(&[(7, 42, "Own seller"), (8, 43, "Other seller")])],
    );
    let kind = SaleKind::Sell;
    for (seq, (request, code)) in [
        ("register", register.as_slice()),
        ("remove", remove.as_slice()),
        ("trade", trade.as_slice()),
        ("query", &[ItemCode::NotAllowed]),
    ]
    .into_iter()
    .flat_map(|(request, codes)| codes.iter().map(move |&code| (request, code)))
    .enumerate()
    {
        let seq = seq as u16;
        let code_name = code.name().unwrap();
        writeln!(
            profile,
            "[blc.board.codes.{request}.{code_name}]\ntext='board.{request}.{code_name}'"
        )
        .unwrap();
        writeln!(
            strings,
            "\"board.{request}.{code_name}\"='{request} refused: {code_name}'"
        )
        .unwrap();
        let message = match request {
            "register" => M::SaleBoardRegister {
                seq,
                kind,
                title: "éé".into(),
                memo: "åßø".into(),
                price: 0,
            },
            "remove" => M::SaleBoardRemove { seq, kind, post: 7 },
            "trade" => M::SaleBoardTrade {
                seq,
                kind,
                post: 8,
                fee: 21,
            },
            _ => M::SaleBoardQuery {
                seq,
                kind,
                page: 0,
                open: false,
            },
        };
        script = on(script, message, vec![ack(seq, code)]);
    }
    script = on(
        script,
        M::SaleBoardQuery {
            seq: 12,
            kind,
            page: 0,
            open: false,
        },
        vec![ack(12, ItemCode::Stale)],
    );
    script = on(
        script,
        M::SaleBoardTrade {
            seq: 13,
            kind,
            post: 8,
            fee: 21,
        },
        vec![ServerMessage::ItemResult {
            seq: 13,
            code: ItemCode::Stale,
            detail: Some(cs_client::session::messages::ItemDetail {
                text: "board.detail".parse().unwrap(),
                args: vec!["17".into()],
            }),
        }],
    );
    fixture.insert("profile/ui/boards.toml", profile);
    fixture.insert("strings/en/board.toml", strings);
    let items = "strings/en/items.toml";
    let item_strings = String::from_utf8(fixture.read(items, 32768).unwrap()).unwrap();
    fixture.insert(
        items,
        format!("{item_strings}\n\"items.code.stale\"='Fallback stale'"),
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, fixture_tables);
    send_signal(&mut front, &mut clock, 42);
    let register_box = |front: &mut FrontRuntime, clock: &mut FrameLoop, response| {
        ui_click(front, clock, BOARD, "btn_register");
        assert_eq!(box_text(front), "Post for 13 coins?");
        assert!(!shown(front, EDIT));
        answer(front, clock, response);
    };
    register_box(&mut front, &mut clock, BoxAnswer::No);
    assert!(!shown(&front, EDIT));
    register_box(&mut front, &mut clock, BoxAnswer::Yes);
    let edit_id = front.ui.windows.named_window(EDIT).unwrap();
    assert_eq!(front.ui.windows.focused_target(), Some(edit_id));
    let [left, top, right, bottom] = front.ui.windows.window(edit_id).unwrap().rect();
    let [width, height] = front.ui.windows.viewport();
    assert!((left + right - width as i32).abs() <= 1 && (top + bottom - height as i32).abs() <= 1);
    let focused = |front: &FrontRuntime, control_id| {
        assert_eq!(
            window_tree(front, EDIT).focused_entry(),
            Some(control(front, EDIT, control_id))
        );
    };
    focused(&front, "edit_title");
    named_key(&mut front, &mut clock, KeyCode::Tab, NamedKey::Tab);
    focused(&front, "edit_price");
    board_text_input(&mut front, &mut clock, "12x3456");
    assert_eq!(value(&front, EDIT, "edit_price"), "1234");
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(!shown(&front, EDIT));
    assert_eq!(value(&front, EDIT, "edit_price"), "");
    assert!(sent(&recording).is_empty());

    let assert_red = |front: &FrontRuntime, text: &str| {
        assert!(
            front
                .hud()
                .unwrap()
                .lines()
                .iter()
                .any(|line| line.text == text && line.colour == 0xffff0000),
            "{text}"
        );
    };
    for code in register {
        register_box(&mut front, &mut clock, BoxAnswer::Yes);
        focused(&front, "edit_title");
        board_text_input(&mut front, &mut clock, "ééø");
        assert_eq!(value(&front, EDIT, "edit_title"), "éé");
        named_key(&mut front, &mut clock, KeyCode::Tab, NamedKey::Tab);
        focused(&front, "edit_price");
        board_text_input(&mut front, &mut clock, "invalid");
        assert_eq!(value(&front, EDIT, "edit_price"), "");
        named_key(&mut front, &mut clock, KeyCode::Tab, NamedKey::Tab);
        focused(&front, "edit_memo");
        board_text_input(&mut front, &mut clock, "åßøç");
        assert_eq!(value(&front, EDIT, "edit_memo"), "åßø");
        named_key(&mut front, &mut clock, KeyCode::Tab, NamedKey::Tab);
        focused(&front, "edit_title");
        named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
        frames(&mut front, &mut clock, 3);
        assert!(!shown(&front, EDIT));
        for entry in ["edit_title", "edit_price", "edit_memo"] {
            assert_eq!(value(&front, EDIT, entry), "");
        }
        assert_red(&front, &format!("register refused: {}", code.name().unwrap()));
    }
    for code in remove {
        ui_click(&mut front, &mut clock, BOARD, "btn_remove");
        assert_red(&front, &format!("remove refused: {}", code.name().unwrap()));
    }
    ui_click(&mut front, &mut clock, BOARD, "text_01");
    for code in trade {
        ui_click(&mut front, &mut clock, BOARD, "btn_trade");
        answer(&mut front, &mut clock, BoxAnswer::Yes);
        assert_red(&front, &format!("trade refused: {}", code.name().unwrap()));
        assert!(shown(&front, BOARD));
    }
    ui_click(&mut front, &mut clock, BOARD, "btn_refresh");
    assert_red(&front, "query refused: not_allowed");
    frames(&mut front, &mut clock, 65);
    ui_click(&mut front, &mut clock, BOARD, "btn_refresh");
    assert_eq!(notices(&front, "Fallback stale"), 0);
    ui_click(&mut front, &mut clock, BOARD, "btn_trade");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert_red(&front, "Refusal detail 17");
    assert_eq!(sent(&recording).len(), 14);
}

#[test]
fn t_blc_02_remove_authority_whisper_and_successful_trade() {
    for gm_level in [0, 3, 4] {
        let mut source = extras_source();
        source.insert(
            "strings/en/items.toml",
            format!(
                "{}\n\"items.trade.waiting\"='Waiting for {{other}}'\n",
                String::from_utf8(source.read("strings/en/items.toml", 32768).unwrap()).unwrap(),
            ),
        );
        let hud = "profile/hud.toml";
        let settings = String::from_utf8(source.read(hud, 32768).unwrap()).unwrap();
        source.insert(
            hud,
            format!("chat.channels=[{{name='whisper',send='whisper',receive=['whisper']}}]\n{settings}"),
        );
        let registry_id = layout::registry::ASSET_ID;
        let mut registry = String::from_utf8(source.read(registry_id, 32768).unwrap()).unwrap();
        register(
            &mut source,
            &mut registry,
            "item_service",
            "[]",
            "[0,0,100,70]",
            &[],
        );
        source.insert(registry_id, registry);
        companion_table(&mut source, "item_services", "[[row]]\nid=4\nkey='board_fixture'");
        let own = M::SaleBoardRemove {
            seq: 0,
            kind: SaleKind::Sell,
            post: 7,
        };
        let other = M::SaleBoardRemove {
            seq: 1,
            kind: SaleKind::Sell,
            post: 8,
        };
        let seq = if gm_level == 4 { 2 } else { 1 };
        let trade = M::SaleBoardTrade {
            seq,
            kind: SaleKind::Sell,
            post: 8,
            fee: 21,
        };
        let script = on(
            WorldScript::new(OWN),
            ClientMessage::Emote { action: 42 },
            vec![board_list(&[(7, 42, "Own seller"), (8, 43, "Other seller")])],
        );
        let script = on(
            script,
            ClientMessage::Emote { action: 21 },
            vec![
                menu(21),
                ServerMessage::ShopOpen {
                    npc: OTHER,
                    shop: 1,
                    currency: 0,
                    tax_percent: 0,
                    entries: vec![],
                    grant: None,
                    pages: 1,
                    page_size: 1,
                },
                ServerMessage::StorageOpen {
                    npc: OTHER,
                    area: 2,
                    size: 1,
                    pages: 1,
                    money: 0,
                    slots: vec![],
                },
                ServerMessage::ServiceOpen {
                    npc: OTHER,
                    service: 4,
                },
            ],
        )
        .on_send(own.clone(), [(1, ack(0, ItemCode::Ok))])
        .on_send(other.clone(), [(1, ack(1, ItemCode::Ok))])
        .on_send(
            trade.clone(),
            [
                (3, ack(seq, ItemCode::Ok)),
                (
                    12,
                    ServerMessage::TradeState {
                        state: TradePhase::Waiting,
                        partner: Some(TradePartner {
                            id: OTHER,
                            name: "Other seller".into(),
                        }),
                        decided_self: false,
                        decided_partner: false,
                        reason: None,
                        detail: None,
                    },
                ),
            ],
        );
        let stub_spec = fixture::stub(CHARACTERS, "").replacen(
            "account = { ",
            &format!("account = {{ gm_level = {gm_level}, "),
            1,
        );
        let port = StubConfig::parse(stub_spec.as_bytes())
            .unwrap()
            .into_port(3, "|")
            .unwrap()
            .with_world_script(script);
        let (mut front, mut clock, recording) =
            movement_session_with_port(port, &source, "0.05", fixture_tables);
        send_signal(&mut front, &mut clock, 42);
        ui_click(&mut front, &mut clock, BOARD, "btn_whisper");
        ui_click(&mut front, &mut clock, BOARD, "btn_trade");
        assert!(front.ui.messages.focused().is_none());
        assert!(sent(&recording).is_empty());
        ui_click(&mut front, &mut clock, BOARD, "btn_remove");
        assert_eq!(sent(&recording), std::slice::from_ref(&own));
        ui_click(&mut front, &mut clock, BOARD, "text_01");
        ui_click(&mut front, &mut clock, BOARD, "btn_remove");
        let mut expected = vec![own];
        if gm_level == 4 {
            expected.push(other);
        }
        assert_eq!(sent(&recording), expected);
        ui_click(&mut front, &mut clock, BOARD, "btn_whisper");
        let verify_whisper = |front: &mut FrontRuntime, clock: &mut FrameLoop, body| {
            named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
            board_text_input(front, clock, body);
            named_key(front, clock, KeyCode::Enter, NamedKey::Enter);
            assert!(recording.messages().iter().any(|entry| matches!(&entry.message,
                ClientMessage::ChatSend { channel: ChatChannel::Whisper, to: Some(name), text }
                    if name == "Other seller" && text == body
            )));
        };
        verify_whisper(&mut front, &mut clock, "Is it available?");
        ui_click(&mut front, &mut clock, BOARD, "text_00");
        ui_click(&mut front, &mut clock, BOARD, "btn_whisper");
        verify_whisper(&mut front, &mut clock, "I can collect it today.");
        ui_click(&mut front, &mut clock, BOARD, "text_01");
        ui_click(&mut front, &mut clock, BOARD, "btn_trade");
        assert_eq!(box_text(&front), "Ask Other seller to trade for 21 coins?");
        answer(&mut front, &mut clock, BoxAnswer::No);
        assert_eq!(sent(&recording), expected);

        let row = point(&front, BOARD, "text_01");
        for state in [ButtonState::Pressed, ButtonState::Released]
            .into_iter()
            .cycle()
            .take(4)
        {
            mouse(&mut front, &mut clock, MouseButton::Left, state, row);
        }
        assert_eq!(value(&front, MEMO, "text_memo"), "Sample memo");
        send_signal(&mut front, &mut clock, 21);
        let npc_windows = [MEMO, "npc_menu", "shop", "storage", "item_service"];
        for name in npc_windows {
            assert!(shown(&front, name), "{name}");
        }
        ui_click(&mut front, &mut clock, BOARD, "btn_trade");
        assert_eq!(box_text(&front), "Ask Other seller to trade for 21 coins?");
        answer(&mut front, &mut clock, BoxAnswer::Yes);
        expected.push(trade);
        assert_eq!(sent(&recording), expected);
        assert_eq!(notices(&front, "Trade sent to Other seller"), 1);
        for name in npc_windows.into_iter().chain([BOARD]) {
            assert!(!shown(&front, name), "{name}");
        }
        run_until(&mut front, &mut clock, |front| {
            front.ui.messages.focused().is_some()
        });
        assert_eq!(
            front.ui.messages.focused().unwrap().request().role,
            "items.trade.waiting"
        );
        assert_eq!(box_text(&front), "Waiting for Other seller");
    }
}

// T-BLC-01 (BLC-010): the HUD action and the selector each ask for page 0 of their kind; the
// board opens focused showing only its kind's title; the selector's Close and Escape only hide it.
#[test]
fn t_blc_01_hud_action_and_selector_open_each_kind() {
    const SELECT: &str = "sale_board_select";
    let mut source = extras_source();
    let hud = "profile/hud.toml";
    let settings = String::from_utf8(source.read(hud, 32768).unwrap()).unwrap();
    let action = "{ control='btn_05', action='window', arg='status' }";
    assert!(settings.contains(action));
    source.insert(
        hud,
        settings.replace(
            action,
            "{ control='btn_05', action='server', arg='sale_board_buy' }",
        ),
    );
    let registry_id = layout::registry::ASSET_ID;
    let mut registry = String::from_utf8(source.read(registry_id, 32768).unwrap()).unwrap();
    let button = "kind='button'";
    register(
        &mut source,
        &mut registry,
        SELECT,
        "[]",
        "[0,0,120,40]",
        &[
            ("btn_buy", "[5,5,35,30]", button),
            ("btn_sell", "[45,5,75,30]", button),
            ("btn_close", "[85,5,115,30]", button),
        ],
    );
    source.insert(registry_id, registry);
    let query = |seq, kind| M::SaleBoardQuery {
        seq,
        kind,
        page: 0,
        open: true,
    };
    let listed = |kind| {
        let mut list = board_list(&[(8, 43, "Other seller")]);
        if let ServerMessage::SaleBoardList { kind: listed, .. } = &mut list {
            *listed = kind;
        }
        list
    };
    let script = on(
        WorldScript::new(OWN),
        query(0, SaleKind::Buy),
        vec![listed(SaleKind::Buy), ack(0, ItemCode::Ok)],
    );
    let script = on(
        script,
        query(1, SaleKind::Sell),
        vec![listed(SaleKind::Sell), ack(1, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, fixture_tables);
    let sell_title =
        |front: &FrontRuntime| window_tree(front, BOARD).is_visible(control(front, BOARD, "img_title_sell"));
    let board_focused =
        |front: &FrontRuntime| front.ui.windows.focused_target() == front.ui.windows.named_window(BOARD);

    task(&mut front, &mut clock, "btn_05");
    assert_eq!(sent(&recording), [query(0, SaleKind::Buy)]);
    assert!(shown(&front, BOARD));
    assert!(board_focused(&front));
    assert!(!sell_title(&front));
    ui_click(&mut front, &mut clock, BOARD, "btn_exit");
    assert!(!shown(&front, BOARD));

    for close_button in [true, false] {
        front.open_window(SELECT, false, false).unwrap();
        frames(&mut front, &mut clock, 2);
        assert!(shown(&front, SELECT));
        if close_button {
            ui_click(&mut front, &mut clock, SELECT, "btn_close");
        } else {
            named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
        }
        assert!(!shown(&front, SELECT));
    }
    assert_eq!(sent(&recording).len(), 1);
    front.open_window(SELECT, false, false).unwrap();
    frames(&mut front, &mut clock, 2);
    ui_click(&mut front, &mut clock, SELECT, "btn_sell");
    assert!(!shown(&front, SELECT));
    assert_eq!(
        sent(&recording),
        [query(0, SaleKind::Buy), query(1, SaleKind::Sell)]
    );
    assert!(shown(&front, BOARD));
    assert!(board_focused(&front));
    assert!(sell_title(&front));
}

#[test]
fn t_ixc_09_fortune_hint_and_greeting_follow_their_child_pages() {
    let script = on(
        WorldScript::new(OWN),
        choose(22),
        vec![ServerMessage::FortuneOpen {
            npc: Some(OTHER),
            token: 22,
            cards: 3,
        }],
    );
    let script = on(
        script,
        M::FortuneDraw {
            seq: 0,
            token: 22,
            pick: 2,
        },
        vec![
            ServerMessage::FortuneCard {
                token: 22,
                fortune: 3,
            },
            ack(0, ItemCode::Ok),
        ],
    );
    let script = on(
        script,
        ClientMessage::Emote { action: 29 },
        vec![ServerMessage::NpcWindowClose {
            npc: OTHER,
            window: NpcWindow::Menu,
            code: Some(ItemCode::NotAllowed),
            detail: Some(cs_client::session::messages::ItemDetail {
                text: "items.fortune.used".parse().unwrap(),
                args: vec![],
            }),
        }],
    );
    let (mut front, mut clock, recording) = setup(script, 22);
    ui_click(&mut front, &mut clock, "npc_menu", "choose");
    assert!(shown(&front, FORTUNE));
    assert!(panel_shown(&front, FORTUNE, &["base_pick", "str_hint"]));
    assert!(!panel_shown(&front, FORTUNE, &["base_card", "str_greeting"]));
    let tree = window_tree(&front, FORTUNE);
    let hint = tree.find(["base_pick", "str_hint"]).unwrap();
    let hint = tree.node(hint).unwrap();
    assert!(hint.text.is_none());
    assert!(matches!(&hint.kind, layout::NodeKind::Text(label)
        if matches!(&label.text, Some(layout::TextValue::Literal(value)) if value == "Choose a card")));
    panel_click(&mut front, &mut clock, FORTUNE, "base_pick/btn_card_2");
    frames(&mut front, &mut clock, 80);
    ui_click(&mut front, &mut clock, FORTUNE, "btn_ok");
    assert!(!panel_shown(&front, FORTUNE, &["base_pick", "str_hint"]));
    assert!(panel_shown(&front, FORTUNE, &["base_card", "str_greeting"]));
    let tree = window_tree(&front, FORTUNE);
    let greeting = tree.find(["base_card", "str_greeting"]).unwrap();
    assert_eq!(
        tree.node(greeting).unwrap().text.as_deref(),
        Some("Welcome, Test Player")
    );
    frames(&mut front, &mut clock, 80);
    ui_click(&mut front, &mut clock, FORTUNE, "btn_ok");
    let title = front
        .hud()
        .unwrap()
        .m13_control(FORTUNE, "base_result/str_title")
        .unwrap();
    assert_eq!(
        window_tree(&front, FORTUNE).node(title).unwrap().text.as_deref(),
        Some("Synthetic result")
    );
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    assert!(
        draw.quads
            .iter()
            .any(|quad| quad.texture.asset_id() == Some("textures/synthetic_card.ktx2"))
    );
    // IXC-066: the fortune window has no close control; a layout's `btn_close` does nothing, Escape closes.
    ui_click(&mut front, &mut clock, FORTUNE, "btn_close");
    assert!(shown(&front, FORTUNE));
    assert!(matches!(
        sent(&recording).as_slice(),
        [M::FortuneDraw { pick: 2, .. }]
    ));
    named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
    assert!(!shown(&front, FORTUNE));
    assert!(matches!(
        sent(&recording).as_slice(),
        [
            M::FortuneDraw { pick: 2, .. },
            M::FortuneClose {
                token: 22,
                reason: FortuneCloseReason::Closed
            },
        ]
    ));
    send_signal(&mut front, &mut clock, 29);
    frames(&mut front, &mut clock, 10);
    assert!(
        std::iter::from_fn(|| front.poll_world()).any(|message| matches!(message,
            ServerMessage::NpcWindowClose { detail: Some(detail), .. } if detail.text.as_str() == "items.fortune.used"
        )),
        "daily refusal was not delivered"
    );
    assert_eq!(box_text(&front), "Already drawn today");
}

#[test]
fn t_ixc_09_seal_candidates_use_sparse_slot_ids_and_select_the_clicked_character() {
    let at = at(BAG, 0);
    let script = WorldScript::new(OWN).at(1, snapshot(15, 0, 100, vec![(at, stack(100, 1))]));
    let script = on(
        script,
        M::SealList {
            seq: 0,
            mode: SealMode::Seal,
            at,
            serial: 100,
        },
        vec![
            ServerMessage::SealCandidates {
                mode: SealMode::Seal,
                serial: 100,
                slots: vec![
                    SealCandidate {
                        slot: 4,
                        selectable: true,
                        character: Some(CharacterSummary {
                            id: 98,
                            name: "Fixture Candidate".into(),
                            nation: 1,
                            race: 1,
                            class: 1,
                            level: 4,
                            zone: 1,
                            appearance: vec![],
                            equipment: vec![],
                        }),
                    },
                    SealCandidate {
                        slot: 9,
                        selectable: false,
                        character: None,
                    },
                    SealCandidate {
                        slot: 6,
                        selectable: true,
                        character: Some(CharacterSummary {
                            id: 97,
                            name: "Second Candidate".into(),
                            nation: 1,
                            race: 1,
                            class: 1,
                            level: 5,
                            zone: 1,
                            appearance: vec![],
                            equipment: vec![],
                        }),
                    },
                ],
            },
            ack(0, ItemCode::Ok),
        ],
    );
    let script = on(
        script,
        M::SealCharacter {
            seq: 1,
            at,
            serial: 100,
            character: 98,
            name: "Fixture Candidate".into(),
            code: "test-code".into(),
        },
        vec![ack(1, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = setup(script, 23);
    ui_click(&mut front, &mut clock, "npc_menu", "choose");
    assert!(shown(&front, SEAL));
    assert!(!recording.requests().iter().any(|entry| matches!(
        entry.request,
        WorldRequest::World(ClientMessage::NpcMenuChoice { .. })
    )));
    panel_click(&mut front, &mut clock, SEAL, "base_start/btn_seal");
    assert!(shown(&front, STAGING));
    let cell = point(&front, STAGING, "area_copy");
    click_at(&mut front, &mut clock, cell, MouseButton::Right);
    assert_eq!(asset_count(&mut front), 1);
    ui_click(&mut front, &mut clock, STAGING, "btn_ok");
    assert_eq!(box_text(&front), "Bind this seal?");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert!(shown(&front, SEAL));
    let tree = window_tree(&front, SEAL);
    assert!(!panel_shown(&front, SEAL, &["base_pick", "btn_slot_0"]));
    for slot in ["btn_slot_4", "btn_slot_6", "btn_slot_9"] {
        assert!(panel_shown(&front, SEAL, &["base_pick", slot]));
    }
    let caption = tree.find(["base_pick", "btn_slot_4", "caption"]).unwrap();
    assert_eq!(
        tree.node(caption).unwrap().text.as_deref(),
        Some("Fixture Candidate / 4 / Fixture Class")
    );
    let empty = tree.find(["base_pick", "btn_slot_9", "caption"]).unwrap();
    assert_eq!(tree.node(empty).unwrap().text.as_deref(), Some("Vacant"));
    assert!(
        tree.node(tree.find(["base_pick", "btn_slot_9"]).unwrap())
            .unwrap()
            .disabled
    );
    panel_click(&mut front, &mut clock, SEAL, "base_pick/btn_slot_9");
    panel_click(&mut front, &mut clock, SEAL, "base_pick/btn_ok");
    assert!(panel_shown(&front, SEAL, &["base_pick"]));
    panel_click(&mut front, &mut clock, SEAL, "base_pick/btn_slot_6");
    panel_click(&mut front, &mut clock, SEAL, "base_pick/btn_slot_4");
    panel_click(&mut front, &mut clock, SEAL, "base_pick/btn_ok");
    front.queue_input(InputEvent::Text(TextEvent::Chars("test-code".into())));
    clock.run(&mut front);
    panel_click(&mut front, &mut clock, SEAL, "base_code/btn_confirm");
    assert!(!shown(&front, SEAL));
    assert_eq!(notices(&front, "Seal bound"), 1);
    assert!(matches!(
        sent(&recording).as_slice(),
        [M::SealList { seq: 0, .. }, M::SealCharacter { seq: 1, .. }]
    ));
}

// IXC-042, IXC-046, IXC-047: unseal mode places a sealed item dropped onto `area_input`; a refused release prints
// `ixc.seal.release_failed` (or the reply's detail) and leaves the release panel shown.
#[test]
fn t_ixc_06_unseal_by_drop_onto_area_input_and_a_refused_release() {
    let at = at(BAG, 0);
    let sealed = || ItemInst {
        serial: 300,
        ..stack(SEALED_ITEM, 1)
    };
    let script = WorldScript::new(OWN).at(1, snapshot(15, 0, 100, vec![(at, sealed())]));
    let script = on(
        script,
        M::SealList {
            seq: 0,
            mode: SealMode::Unseal,
            at,
            serial: 300,
        },
        vec![
            ServerMessage::SealCandidates {
                mode: SealMode::Unseal,
                serial: 300,
                slots: vec![
                    SealCandidate {
                        slot: 0,
                        selectable: false,
                        character: None,
                    },
                    SealCandidate {
                        slot: 6,
                        selectable: true,
                        character: None,
                    },
                ],
            },
            ack(0, ItemCode::Ok),
        ],
    );
    let release = |seq| M::UnsealCharacter {
        seq,
        at,
        serial: 300,
        slot: 6,
    };
    let script = on(script, release(1), vec![ack(1, ItemCode::NotAllowed)]);
    let script = on(
        script,
        release(2),
        vec![ServerMessage::ItemResult {
            seq: 2,
            code: ItemCode::NotAllowed,
            detail: Some(cs_client::session::messages::ItemDetail {
                text: "items.fortune.used".parse().unwrap(),
                args: vec![],
            }),
        }],
    );
    let (mut front, mut clock, recording) = setup(script, 23);
    ui_click(&mut front, &mut clock, "npc_menu", "choose");
    panel_click(&mut front, &mut clock, SEAL, "base_start/btn_unseal");
    assert!(shown(&front, STAGING));
    // Drag the sealed copy onto `area_input`.
    let from = point(&front, STAGING, "area_copy");
    let to = point(&front, STAGING, "area_input");
    front.queue_input(InputEvent::CursorMoved(from));
    clock.run(&mut front);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        from,
    );
    front.queue_input(InputEvent::CursorMoved(to));
    clock.run(&mut front);
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        to,
    );
    frames(&mut front, &mut clock, 3);
    ui_click(&mut front, &mut clock, STAGING, "btn_ok");
    assert_eq!(box_text(&front), "Release this seal?");
    answer(&mut front, &mut clock, BoxAnswer::Yes);
    assert!(shown(&front, SEAL));
    assert!(panel_shown(&front, SEAL, &["base_release"]));
    assert!(panel_shown(&front, SEAL, &["base_release", "btn_slot_6"]));
    for (seq, expected) in [(1, "Release refused"), (2, "Already drawn today")] {
        panel_click(&mut front, &mut clock, SEAL, "base_release/btn_slot_6");
        panel_click(&mut front, &mut clock, SEAL, "base_release/btn_ok");
        frames(&mut front, &mut clock, 3);
        assert_eq!(sent(&recording).last(), Some(&release(seq)));
        assert_eq!(notices(&front, expected), 1, "{expected}");
        assert!(shown(&front, SEAL), "a refused release leaves the panel shown");
        assert!(panel_shown(&front, SEAL, &["base_release"]));
    }
    assert_eq!(notices(&front, "Release refused"), 1);
    assert!(matches!(
        sent(&recording).as_slice(),
        [
            M::SealList {
                mode: SealMode::Unseal,
                serial: 300,
                ..
            },
            M::UnsealCharacter { .. },
            M::UnsealCharacter { .. }
        ]
    ));
}

fn sealed_item() -> ItemInst {
    ItemInst {
        serial: SEALED_SERIAL,
        ..stack(SEALED_ITEM, 1)
    }
}

fn seal_records() -> ServerMessage {
    ServerMessage::SealRecords {
        full: true,
        records: vec![SealRecord {
            serial: SEALED_SERIAL,
            name: "Fixture Record".into(),
            nation: 1,
            race: 6,
            class: 7,
            level: 12,
            progress: 7_250,
        }],
        removed: vec![],
    }
}

fn seal_info() -> ServerMessage {
    ServerMessage::SealInfo {
        serial: SEALED_SERIAL,
        character: CharacterSummary {
            id: 98,
            name: "Fixture Sealed Character".into(),
            nation: 1,
            race: 6,
            class: 7,
            level: 13,
            zone: 1,
            appearance: vec![],
            equipment: vec![],
        },
        stats: vec![StatValue { id: 4, value: -2 }],
        free_stat_points: 0,
        free_skill_points: 5,
        pages: vec![SealSkillPage { page: 2, points: 0 }],
        money: 12_345,
        places: vec![SealPlace {
            pos: at(BAG, 2),
            item: 100,
            count: 6,
            durability: 3,
            state: 0,
        }],
    }
}

fn seal_click_session(script: WorldScript, right_click_rows: &str) -> (FrontRuntime, FrameLoop, Recording) {
    seal_click_session_from(extras_source(), script, right_click_rows)
}

fn seal_click_session_from(
    mut source: MemorySource,
    script: WorldScript,
    right_click_rows: &str,
) -> (FrontRuntime, FrameLoop, Recording) {
    let items = "profile/ui/items.toml";
    let settings = String::from_utf8(source.read(items, 32768).unwrap()).unwrap();
    source.insert(items, format!("{settings}\n{right_click_rows}"));
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
        fixture_tables(content);
        fixture_layouts(content);
        let inventory = content.layouts.remove("ui/item-test.cslayout").unwrap();
        content
            .layouts
            .insert("ui/hud/inventory.cslayout".into(), inventory);
        for (table, id, name) in [
            ("races", 6_u32, "ixc.fixture.race"),
            ("classes", 7_u32, "ixc.fixture.class"),
        ] {
            content.tables.insert(
                table.into(),
                fixture_entity_table(
                    "[[column]]\nname='id'\ntype='u32'\nkey=true\n[[column]]\nname='name'\ntype='text'",
                    vec![RowInput::new(()).with("id", id).with("name", name)],
                ),
            );
        }
        content.tables.insert(
            "stats".into(),
            fixture_entity_table(
                "[[column]]\nname='id'\ntype='u32'\nkey=true\n[[column]]\nname='key'\ntype='string'",
                vec![
                    RowInput::new(()).with("id", 4_u32).with("key", "focus"),
                    RowInput::new(()).with("id", 5_u32).with("key", "tempo"),
                ],
            ),
        );
    });
    frames(&mut front, &mut clock, 4);
    (front, clock, recording)
}

fn item_requests(recording: &Recording) -> Vec<ClientMessage> {
    recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| {
            matches!(
                message,
                ClientMessage::ItemMove { .. } | ClientMessage::SealInfoRequest { .. }
            )
        })
        .collect()
}

/// IWN-050 (Q-2013): a right click that only asks for seal information sets no right-click suppression. The
/// request's lock hides the tooltip; once the reply unlocks the window and nothing covers the cell, it shows again
/// with the cursor unmoved.
#[test]
fn iwn_050_q2013_an_information_right_click_leaves_the_tooltip() {
    let request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    let script = WorldScript::new(OWN)
        .at(1, snapshot(0, 0, 100, vec![(at(BAG, 0), sealed_item())]))
        .at(1, seal_records())
        .on_send(request.clone(), [(12, seal_info()), (13, ack(0, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_click_session(script, "");
    open(&mut front, &mut clock);
    hover(&mut front, &mut clock, "inventory", "bag0");
    assert_eq!(value(&front, "item_info", "string_1"), "Fixture Record");
    let bag = point(&front, "inventory", "bag0");
    let inventory = front.ui.windows.named_window("inventory").unwrap();
    click_at(&mut front, &mut clock, bag, MouseButton::Right);
    assert_eq!(item_requests(&recording), std::slice::from_ref(&request));
    assert!(item_core(&front).locked(inventory));
    run_until(&mut front, &mut clock, |front| {
        !item_core(front).locked(inventory)
    });
    // The information window opens over the cell; hiding it keeps the cursor still over the bag cell.
    let info = front.ui.windows.named_window(INFO).unwrap();
    front.ui.windows.hide_immediately(info);
    frames(&mut front, &mut clock, 2);
    assert!(shown(&front, "item_info"));
    assert_eq!(value(&front, "item_info", "string_1"), "Fixture Record");
}

#[test]
fn sealed_bag_item_right_click_requests_and_renders_information() {
    let request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    let script = WorldScript::new(OWN)
        .at(1, snapshot(0, 0, 100, vec![(at(BAG, 0), sealed_item())]))
        .at(1, seal_records())
        .on_send(request.clone(), [(12, seal_info()), (13, ack(0, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_click_session(script, "");
    open(&mut front, &mut clock);
    assert_eq!(asset_count(&mut front), 1);
    hover(&mut front, &mut clock, "inventory", "bag0");
    assert_eq!(value(&front, "item_info", "string_1"), "Fixture Record");
    assert_eq!(value(&front, "item_info", "string_2"), "12");

    let bag = point(&front, "inventory", "bag0");
    let inventory = front.ui.windows.named_window("inventory").unwrap();
    click_at(&mut front, &mut clock, bag, MouseButton::Right);
    assert_eq!(item_requests(&recording), std::slice::from_ref(&request));
    assert!(item_core(&front).locked(inventory));
    assert!(!shown(&front, INFO));

    run_until(&mut front, &mut clock, |front| shown(front, INFO));
    assert_eq!(
        value(&front, INFO, "text_character"),
        "Fixture Sealed Character / 13 / Fixture Race / Fixture Class / 12,345"
    );
    assert_eq!(value(&front, INFO, "text_points"), "0 / 5 / -2 / 0 / [0] / []");
    assert_eq!(value(&front, INFO, "text_item_count"), "6");
    let tree = window_tree(&front, INFO);
    assert!(tree.is_visible(control(&front, INFO, "text_matching_page")));
    assert!(tree.is_visible(control(&front, INFO, "text_shared_page")));
    assert!(!tree.is_visible(control(&front, INFO, "text_other_page")));
    assert_eq!(asset_count(&mut front), 2);
    hover(&mut front, &mut clock, INFO, "area_item");
    assert_eq!(value(&front, "item_info", "string_1"), "Sealed inventory item");

    run_until(&mut front, &mut clock, |front| {
        !item_core(front).locked(inventory)
    });
    ui_click(&mut front, &mut clock, INFO, "btn_close");
    assert!(!shown(&front, INFO));
    click_at(&mut front, &mut clock, bag, MouseButton::Right);
    assert!(shown(&front, INFO));
    assert_eq!(item_requests(&recording), [request]);
}

#[test]
fn t_ixc_09_replacing_seal_information_clears_missing_values_and_preserves_zero() {
    let second_serial = SEALED_SERIAL + 1;
    let mut records = seal_records();
    if let ServerMessage::SealRecords { records, .. } = &mut records {
        let mut second = records[0].clone();
        second.serial = second_serial;
        records.push(second);
    }
    let mut second = seal_info();
    if let ServerMessage::SealInfo {
        serial,
        character,
        stats,
        pages,
        places,
        ..
    } = &mut second
    {
        *serial = second_serial;
        character.name = "Second Sealed Character".into();
        character.class = 8;
        *stats = vec![StatValue { id: 5, value: 0 }];
        *pages = vec![SealSkillPage { page: 3, points: 0 }];
        places.clear();
    }
    let first_request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    let second_request = ClientMessage::SealInfoRequest {
        seq: 1,
        serial: second_serial,
    };
    let script = WorldScript::new(OWN)
        .at(
            1,
            snapshot(
                0,
                0,
                100,
                vec![
                    (at(BAG, 0), sealed_item()),
                    (
                        at(BAG, 1),
                        ItemInst {
                            serial: second_serial,
                            ..sealed_item()
                        },
                    ),
                ],
            ),
        )
        .at(1, records)
        .on_send(
            first_request.clone(),
            [(1, seal_info()), (2, ack(0, ItemCode::Ok))],
        )
        .on_send(second_request.clone(), [(1, second), (2, ack(1, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_click_session(script, "");
    open(&mut front, &mut clock);
    let initial_icons = asset_count(&mut front);
    let first = point(&front, "inventory", "bag0");
    click_at(&mut front, &mut clock, first, MouseButton::Right);
    assert_eq!(value(&front, INFO, "text_points"), "0 / 5 / -2 / 0 / [0] / []");
    assert_eq!(value(&front, INFO, "text_item_count"), "6");
    assert_eq!(asset_count(&mut front), initial_icons + 1);
    hover(&mut front, &mut clock, INFO, "area_item");
    assert!(shown(&front, "item_info"));
    assert!(panel_shown(&front, INFO, &["text_matching_page"]));
    assert!(panel_shown(&front, INFO, &["text_shared_page"]));
    assert!(!panel_shown(&front, INFO, &["text_other_page"]));

    ui_click(&mut front, &mut clock, INFO, "btn_close");
    frames(&mut front, &mut clock, 22);
    let next = point(&front, "inventory", "bag1");
    click_at(&mut front, &mut clock, next, MouseButton::Right);
    assert_eq!(item_requests(&recording), [first_request, second_request]);
    assert!(shown(&front, INFO));
    assert_eq!(
        value(&front, INFO, "text_character"),
        "Second Sealed Character / 13 / Fixture Race /  / 12,345"
    );
    // Q-2012: a page with no row prints 0; a missing stat stays empty.
    assert_eq!(value(&front, INFO, "text_points"), "0 / 5 /  / 0 / [0] / [0]");
    assert_eq!(value(&front, INFO, "text_item_count"), "");
    assert_eq!(asset_count(&mut front), initial_icons);
    hover(&mut front, &mut clock, INFO, "area_item");
    assert!(!shown(&front, "item_info"));
    assert!(!panel_shown(&front, INFO, &["text_matching_page"]));
    assert!(panel_shown(&front, INFO, &["text_shared_page"]));
    assert!(panel_shown(&front, INFO, &["text_other_page"]));
}

fn move_item(seq: u16, from: Pos, to: Pos, item: &ItemInst) -> ClientMessage {
    ClientMessage::ItemMove {
        seq,
        from,
        to,
        serial: item.serial,
        count: 0,
    }
}

fn moved(from: Pos, to: Pos, item: ItemInst) -> ServerMessage {
    ServerMessage::InventoryUpdate {
        reason: InventoryReason::Move,
        changes: vec![
            SlotChange {
                pos: from,
                inst: None,
            },
            SlotChange {
                pos: to,
                inst: Some(item),
            },
        ],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    }
}

#[test]
fn default_right_click_equips_and_unequips_an_ordinary_item() {
    let item = stack(300, 1);
    let bag = at(BAG, 0);
    let worn = at(WORN, 0);
    let equip = move_item(0, bag, worn, &item);
    let unequip = move_item(1, worn, bag, &item);
    let script = on(
        WorldScript::new(OWN)
            .at(1, snapshot(0, 0, 100, vec![(bag, item.clone())]))
            .at(1, seal_records()),
        equip.clone(),
        vec![moved(bag, worn, item.clone()), ack(0, ItemCode::Ok)],
    );
    let script = on(
        script,
        unequip.clone(),
        vec![moved(worn, bag, item), ack(1, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = seal_click_session(script, "");
    open(&mut front, &mut clock);
    right(&mut front, &mut clock, "bag0");
    right(&mut front, &mut clock, "worn0");
    assert_eq!(item_requests(&recording), [equip, unequip]);
    assert!(!shown(&front, INFO));
}

#[test]
fn earlier_worn_row_unequips_a_sealed_item() {
    let item = sealed_item();
    let bag = at(BAG, 0);
    let worn = at(WORN, 0);
    let unequip = move_item(0, worn, bag, &item);
    let script = on(
        WorldScript::new(OWN)
            .at(1, snapshot(0, 0, 100, vec![(worn, item.clone())]))
            .at(1, seal_records()),
        unequip.clone(),
        vec![moved(worn, bag, item), ack(0, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = seal_click_session(
        script,
        r#"
[[iwn.inventory.right_click]]
when='worn'
action='unequip'
[[iwn.inventory.right_click]]
when='holds_character'
action='seal_info'
"#,
    );
    open(&mut front, &mut clock);
    right(&mut front, &mut clock, "worn0");
    assert_eq!(item_requests(&recording), [unequip]);
    assert!(!shown(&front, INFO));
}

#[test]
fn holds_character_matches_only_the_listed_item_with_a_record() {
    let unrecorded = stack(SEALED_ITEM, 1);
    let bag = at(BAG, 1);
    let worn = at(WORN, 0);
    let equip = move_item(0, bag, worn, &unrecorded);
    let script = on(
        WorldScript::new(OWN)
            .at(
                1,
                snapshot(
                    0,
                    0,
                    100,
                    vec![(at(BAG, 0), sealed_item()), (bag, unrecorded.clone())],
                ),
            )
            .at(1, seal_records()),
        equip.clone(),
        vec![moved(bag, worn, unrecorded), ack(0, ItemCode::Ok)],
    );
    let (mut front, mut clock, recording) = seal_click_session(
        script,
        r#"
[[iwn.inventory.right_click]]
when='holds_character'
action='none'
[[iwn.inventory.right_click]]
when='slots != []'
action='equip'
"#,
    );
    open(&mut front, &mut clock);
    hover(&mut front, &mut clock, "inventory", "bag1");
    assert!(value(&front, "item_info", "string_1").is_empty());
    right(&mut front, &mut clock, "bag0");
    assert!(item_requests(&recording).is_empty());
    right(&mut front, &mut clock, "bag1");
    assert_eq!(item_requests(&recording), [equip]);
}

#[test]
fn sealed_storage_item_right_click_requests_information() {
    const OPEN_STORAGE: u16 = 30;
    let request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    let script = on(
        WorldScript::new(OWN)
            .at(1, snapshot(0, 0, 100, vec![]))
            .at(1, seal_records()),
        ClientMessage::Emote { action: OPEN_STORAGE },
        vec![ServerMessage::StorageOpen {
            npc: OTHER,
            area: 2,
            size: 1,
            pages: 1,
            money: 0,
            slots: vec![ItemSlot {
                pos: at(2, 0),
                inst: sealed_item(),
            }],
        }],
    );
    let script = on(script, request.clone(), vec![seal_info(), ack(0, ItemCode::Ok)]);
    let (mut front, mut clock, recording) = seal_click_session(script, "");
    send_signal(&mut front, &mut clock, OPEN_STORAGE);
    assert!(shown(&front, "storage"));
    assert_eq!(asset_count(&mut front), 1);
    let cell = point(&front, "storage", "store0");
    click_at(&mut front, &mut clock, cell, MouseButton::Right);
    assert_eq!(item_requests(&recording), [request]);
    assert!(shown(&front, INFO));
}

// T-IXC-07 (IXC-050): the seal harness with a trade window, a service window and bag cells in the shop
// window, whose right click rows ask for information only in the IWN-050 contexts listed.
fn seal_context_session(script: WorldScript, contexts: &[&str]) -> (FrontRuntime, FrameLoop, Recording) {
    let mut source = extras_source();
    let items = "profile/ui/items.toml";
    let settings = String::from_utf8(source.read(items, 32768).unwrap()).unwrap();
    source.insert(
        items,
        settings.replace(
            "{kind='items_shop',role='shop'},",
            "{kind='items_shop',role='shop'},\n    {kind='items_own',role='trade_own'},\n    {kind='items_partner',role='trade_partner'},\n    {kind='service_copy',role='copy',area='bag',window='item_service'},",
        ),
    );
    let area = |kind: &str| format!("kind='area'\narea_kind='{kind}'");
    let (own, partner, bag, copy) = (
        area("items_own"),
        area("items_partner"),
        area("items_bag"),
        area("service_copy"),
    );
    let registry_id = layout::registry::ASSET_ID;
    let mut registry = String::from_utf8(source.read(registry_id, 32768).unwrap()).unwrap();
    register(
        &mut source,
        &mut registry,
        "trade",
        "[]",
        "[0,0,180,100]",
        &[
            ("own0", "[5,10,25,30]", &own),
            ("partner0", "[35,10,55,30]", &partner),
            ("bag0", "[5,40,25,60]", &bag),
        ],
    );
    register(
        &mut source,
        &mut registry,
        "item_service",
        "[]",
        "[0,0,180,100]",
        &[("copy0", "[5,40,25,60]", &copy)],
    );
    source.insert(registry_id, registry);
    let shop = [
        node(
            "root.children",
            "shop0",
            "[5,30,25,50]",
            "kind='area'\narea_kind='items_shop'",
        ),
        node("root.children", "bag0", "[35,30,55,50]", &bag),
        node("root.children", "btn_close", "[105,5,170,25]", "kind='button'"),
    ]
    .concat();
    source.insert(
        "ui/merchant/shop.cslayout",
        layout::write(&layout_source("[0,0,175,75]", &shop)).unwrap(),
    );
    companion_table(&mut source, "item_services", "[[row]]\nid=4\nkey='seal_fixture'");
    let rows: String = contexts
        .iter()
        .map(|context| {
            format!("[[iwn.inventory.right_click]]\nwhen='holds_character & ctx = {context}'\naction='seal_info'\n")
        })
        .collect();
    seal_click_session_from(source, script, &rows)
}

// Right clicks `cell` of `window` and checks IXC-050: one `SealInfoRequest` for the serial, the window locked
// until the reply, and `SealInfo` shown in `char_seal_info`.
fn information_from(
    (front, clock, recording): (&mut FrontRuntime, &mut FrameLoop, &Recording),
    window: &str,
    cell: &str,
    request: &ClientMessage,
) {
    assert!(shown(front, window), "{window}");
    let id = front.ui.windows.named_window(window).unwrap();
    let at = point(front, window, cell);
    click_at(front, clock, at, MouseButton::Right);
    let asked: Vec<_> = recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| matches!(message, ClientMessage::SealInfoRequest { .. }))
        .collect();
    assert_eq!(asked, std::slice::from_ref(request), "{window}.{cell}");
    assert!(item_core(front).locked(id), "{window}");
    run_until(front, clock, |front| shown(front, INFO));
    assert_eq!(
        value(front, INFO, "text_character"),
        "Fixture Sealed Character / 13 / Fixture Race / Fixture Class / 12,345"
    );
    run_until(front, clock, |front| !item_core(front).locked(id));
}

#[test]
fn t_ixc_07_information_from_the_trade_context() {
    let request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    const OPEN_TRADE: u16 = 33;
    let script = on(
        WorldScript::new(OWN)
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 2.0, 2, 0))
            .at(1, snapshot(0, 0, 100, vec![]))
            .at(1, seal_records()),
        ClientMessage::Emote { action: OPEN_TRADE },
        vec![
            ServerMessage::TradeState {
                state: TradePhase::Open,
                partner: Some(TradePartner {
                    id: OTHER,
                    name: "Fixture partner".into(),
                }),
                decided_self: false,
                decided_partner: false,
                reason: None,
                detail: None,
            },
            ServerMessage::TradeOffers {
                side: TradeSide::Partner,
                items: vec![TradeEntry {
                    index: 0,
                    inst: sealed_item(),
                }],
                money: 0,
            },
        ],
    )
    .on_send(request.clone(), [(12, seal_info()), (13, ack(0, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_context_session(script, &["trade"]);
    send_signal(&mut front, &mut clock, OPEN_TRADE);
    information_from(
        (&mut front, &mut clock, &recording),
        "trade",
        "partner0",
        &request,
    );
}

#[test]
fn t_ixc_07_information_from_the_stall_context() {
    let request = ClientMessage::SealInfoRequest {
        seq: 1,
        serial: SEALED_SERIAL,
    };
    let contents = ServerMessage::StallContents {
        owner: OTHER,
        open: true,
        code: ItemCode::Ok,
        title: "Fixture seller".into(),
        places: vec![StallPlace {
            place: 0,
            inst: sealed_item(),
            price: 20,
        }],
    };
    let script = on(
        WorldScript::new(OWN)
            .at(1, target_spawn(OTHER, EntityKind::Player, 0.0, 1.0, 1, 0))
            .at(1, sign(OTHER, true, 0))
            .at(1, snapshot(55, 0, 100, vec![]))
            .at(1, seal_records()),
        M::StallBrowse { seq: 0, owner: OTHER },
        vec![contents, ack(0, ItemCode::Ok)],
    )
    .on_send(request.clone(), [(12, seal_info()), (13, ack(1, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_context_session(script, &["stall"]);
    browse(&mut front, &mut clock);
    information_from((&mut front, &mut clock, &recording), BUY, "stall0", &request);
}

const OPEN_SHOP: u16 = 31;

// A shop with one listing of the sealed item's kind, opened by the emote `OPEN_SHOP`, with `bag` in the bag.
fn shop_script(bag: Vec<(Pos, ItemInst)>, records: ServerMessage) -> WorldScript {
    on(
        WorldScript::new(OWN)
            .at(1, snapshot(0, 0, 100, bag))
            .at(1, records),
        ClientMessage::Emote { action: OPEN_SHOP },
        vec![ServerMessage::ShopOpen {
            npc: OTHER,
            shop: 1,
            currency: 0,
            tax_percent: 0,
            entries: vec![ShopEntry {
                item: SEALED_ITEM,
                page: 0,
                place: 0,
                price: 25,
                stock: None,
            }],
            grant: None,
            pages: 1,
            page_size: 1,
        }],
    )
}

// The shop window's bag cells have context `shop_sell` (IXC-050, IWN-024): a right click on a sealed item there
// asks for its serial, locked for the shop window.
#[test]
fn t_ixc_07_information_from_the_shop_sell_context() {
    let request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    let script = shop_script(vec![(at(BAG, 0), sealed_item())], seal_records())
        .on_send(request.clone(), [(12, seal_info()), (13, ack(0, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_context_session(script, &["shop_sell"]);
    send_signal(&mut front, &mut clock, OPEN_SHOP);
    assert_eq!(asset_count(&mut front), 2);
    information_from((&mut front, &mut clock, &recording), "shop", "bag0", &request);
}

// A shop listing has serial 0, and serial 0 never asks (IXC-050, Q-1677): a right click on the shop's own cell
// sends nothing and locks nothing, even with a seal record for serial 0 and a `shop_buy` row that matches.
#[test]
fn t_ixc_07_shop_buy_listing_of_serial_0_never_asks() {
    let mut records = seal_records();
    if let ServerMessage::SealRecords { records, .. } = &mut records {
        let mut listed = records[0].clone();
        listed.serial = 0;
        records.push(listed);
    }
    let (mut front, mut clock, recording) =
        seal_context_session(shop_script(vec![], records), &["shop_buy", "shop_sell"]);
    send_signal(&mut front, &mut clock, OPEN_SHOP);
    assert!(shown(&front, "shop"));
    assert_eq!(asset_count(&mut front), 1);
    let id = front.ui.windows.named_window("shop").unwrap();
    let listing = point(&front, "shop", "shop0");
    click_at(&mut front, &mut clock, listing, MouseButton::Right);
    frames(&mut front, &mut clock, 4);
    assert!(item_requests(&recording).is_empty());
    assert!(!item_core(&front).locked(id));
    assert!(!shown(&front, INFO));
}

#[test]
fn t_ixc_07_information_from_the_service_context() {
    const OPEN_SERVICE: u16 = 32;
    let request = ClientMessage::SealInfoRequest {
        seq: 0,
        serial: SEALED_SERIAL,
    };
    let script = on(
        WorldScript::new(OWN)
            .at(1, snapshot(0, 0, 100, vec![(at(BAG, 0), sealed_item())]))
            .at(1, seal_records()),
        ClientMessage::Emote { action: OPEN_SERVICE },
        vec![ServerMessage::ServiceOpen {
            npc: OTHER,
            service: 4,
        }],
    )
    .on_send(request.clone(), [(12, seal_info()), (13, ack(0, ItemCode::Ok))]);
    let (mut front, mut clock, recording) = seal_context_session(script, &["service"]);
    send_signal(&mut front, &mut clock, OPEN_SERVICE);
    information_from(
        (&mut front, &mut clock, &recording),
        "item_service",
        "copy0",
        &request,
    );
}

const OPEN_STAGING: u16 = 34;

// IWN-050 (Q-2179): the extras harness with a service window whose one input takes two units per right click into
// either of two slots, copy cells `copy0` and `copy1` for the first two bag places, and an item tooltip whose title
// shows the cell's `{count}`. The service opens on the emote `OPEN_STAGING`.
fn staging_session(script: WorldScript) -> (FrontRuntime, FrameLoop, Recording) {
    let mut source = extras_source();
    let items = "profile/ui/items.toml";
    let settings = String::from_utf8(source.read(items, 32768).unwrap()).unwrap();
    let settings = settings
        .replace(
            "{kind='items_shop',role='shop'},",
            "{kind='items_shop',role='shop'},\n    {kind='service_copy',role='copy',area='bag',window='item_service'},",
        )
        .replace(
            "{text='{name}',style='title'},",
            "{text='{name} [{count:int}]',style='title'},",
        );
    source.insert(
        items,
        format!("{settings}\n[iwn.services.pair_fixture]\ncells = [{{role=0,controls=['in0','in1']}}]\n"),
    );
    let (copy, input) = (
        "kind='area'\narea_kind='service_copy'",
        "kind='area'\narea_kind='service_input'",
    );
    let registry_id = layout::registry::ASSET_ID;
    let mut registry = String::from_utf8(source.read(registry_id, 32768).unwrap()).unwrap();
    register(
        &mut source,
        &mut registry,
        "item_service",
        "[]",
        "[0,0,180,100]",
        &[
            ("copy0", "[5,40,25,60]", copy),
            ("copy1", "[30,40,50,60]", copy),
            ("in0", "[60,10,80,30]", input),
            ("in1", "[85,10,105,30]", input),
        ],
    );
    source.insert(registry_id, registry);
    companion_table(
        &mut source,
        "item_services",
        r#"
[[row]]
id = 4
key = "pair_fixture"
inputs = [{ role = 0, key = "target", slots = 2, required = 1, accept = "number = 100", one_per_place = false, count = 2 }]
outcomes = [{ id = 1, key = "done", animation = "none" }]
"#,
    );
    let script = on(
        script,
        ClientMessage::Emote { action: OPEN_STAGING },
        vec![ServerMessage::ServiceOpen {
            npc: OTHER,
            service: 4,
        }],
    );
    seal_click_session_from(source, script, "")
}

/// IWN-050 (Q-2179): a right click that stages two units of a stack of 5 into the service window shows the copy
/// cell's tooltip at once, on the release frame with the cursor still, with the 3 units the cell still draws; a
/// right click that stages the whole stack of 2 empties its cell, which shows no tooltip. Before Q-2179 no tooltip
/// showed after either click until the cursor moved (Q-1908).
#[test]
fn iwn_050_q2179_right_click_staging_shows_the_rest_of_the_stack_at_once() {
    let pair = ItemInst {
        serial: 101,
        ..stack(100, 2)
    };
    let script = WorldScript::new(OWN).at(
        1,
        snapshot(0, 0, 100, vec![(at(BAG, 0), stack(100, 5)), (at(BAG, 1), pair)]),
    );
    let (mut front, mut clock, _) = staging_session(script);
    send_signal(&mut front, &mut clock, OPEN_STAGING);
    assert!(shown(&front, "item_service"));
    let title =
        |front: &FrontRuntime| shown(front, "item_info").then(|| value(front, "item_info", "string_0"));

    hover(&mut front, &mut clock, "item_service", "copy0");
    assert_eq!(title(&front).as_deref(), Some("Fixture wares [5]"));
    let still = point(&front, "item_service", "copy0");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Right,
        ButtonState::Pressed,
        still,
    );
    assert_eq!(
        title(&front).as_deref(),
        Some("Fixture wares [5]"),
        "the press frame: nothing staged yet"
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Right,
        ButtonState::Released,
        still,
    );
    assert_eq!(
        title(&front).as_deref(),
        Some("Fixture wares [3]"),
        "the release frame stages two units and shows the rest at once"
    );
    frames(&mut front, &mut clock, 3);
    assert_eq!(
        title(&front).as_deref(),
        Some("Fixture wares [3]"),
        "the cursor still"
    );

    hover(&mut front, &mut clock, "item_service", "copy1");
    assert_eq!(title(&front).as_deref(), Some("Fixture wares [2]"));
    let still = point(&front, "item_service", "copy1");
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Right,
        ButtonState::Pressed,
        still,
    );
    mouse(
        &mut front,
        &mut clock,
        MouseButton::Right,
        ButtonState::Released,
        still,
    );
    assert_eq!(title(&front), None, "the whole stack moved: its cell is empty");
    frames(&mut front, &mut clock, 3);
    assert_eq!(title(&front), None, "the cursor still");
    // The first cell still shows its rest when the cursor returns.
    hover(&mut front, &mut clock, "item_service", "copy0");
    assert_eq!(title(&front).as_deref(), Some("Fixture wares [3]"));
}

const OPEN_DEPOSIT: u16 = 35;

/// IWN-050 (Q-2191, replacing Q-1804's wait for the cursor to move): a bag item dragged into storage sends its move
/// and locks the window, which shows no tooltip while the request is pending; once the storage answer places the
/// item and unlocks the window, the moved item's tooltip shows at once with the cursor still over the storage cell.
#[test]
fn iwn_050_q2191_a_drop_into_storage_shows_the_moved_item_once_the_answer_places_it() {
    let item = stack(100, 1);
    let bag = at(BAG, 0);
    let stored = at(2, 0);
    let deposit = ClientMessage::ItemMove {
        seq: 0,
        from: bag,
        to: stored,
        serial: item.serial,
        count: 1,
    };
    let placed = ServerMessage::InventoryUpdate {
        reason: InventoryReason::Storage,
        changes: vec![
            SlotChange { pos: bag, inst: None },
            SlotChange {
                pos: stored,
                inst: Some(item.clone()),
            },
        ],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    };
    let script = on(
        WorldScript::new(OWN).at(1, snapshot(0, 0, 100, vec![(bag, item)])),
        ClientMessage::Emote { action: OPEN_DEPOSIT },
        vec![ServerMessage::StorageOpen {
            npc: OTHER,
            area: 2,
            size: 2,
            pages: 1,
            money: 0,
            slots: vec![],
        }],
    )
    .on_send(deposit.clone(), [(8, placed), (9, ack(0, ItemCode::Ok))]);
    let mut source = extras_source();
    let (store, bag_cell) = (
        "kind='area'\narea_kind='items_storage'",
        "kind='area'\narea_kind='items_bag'",
    );
    let storage = [
        node("root.children", "store0", "[5,40,25,60]", store),
        node("root.children", "store1", "[35,40,55,60]", store),
        node("root.children", "bag0", "[5,68,25,88]", bag_cell),
    ]
    .concat();
    source.insert(
        "ui/merchant/storage.cslayout",
        layout::write(&layout_source("[0,0,180,100]", &storage)).unwrap(),
    );
    let (mut front, mut clock, recording) = seal_click_session_from(source, script, "");
    send_signal(&mut front, &mut clock, OPEN_DEPOSIT);
    assert!(shown(&front, "storage"));
    let window = front.ui.windows.named_window("storage").unwrap();
    let title =
        |front: &FrontRuntime| shown(front, "item_info").then(|| value(front, "item_info", "string_0"));
    hover(&mut front, &mut clock, "storage", "bag0");
    assert_eq!(title(&front).as_deref(), Some("Fixture wares"));

    drag(&mut front, &mut clock, "storage", "bag0", "store0");
    assert_eq!(item_requests(&recording), [deposit]);
    assert!(item_core(&front).locked(window), "the request is pending");
    assert_eq!(title(&front), None, "no tooltip while the request is pending");
    run_until(&mut front, &mut clock, |front| !item_core(front).locked(window));
    // Before Q-2191 none showed here until the cursor moved (Q-1804).
    assert_eq!(
        title(&front).as_deref(),
        Some("Fixture wares"),
        "the answer placed the item: its tooltip at once, the cursor still"
    );
    frames(&mut front, &mut clock, 3);
    assert_eq!(
        title(&front).as_deref(),
        Some("Fixture wares"),
        "the cursor still"
    );
    hover(&mut front, &mut clock, "storage", "bag0");
    assert_eq!(title(&front), None, "the bag cell the item left");
}

const FORM: &str = "form_choice";

// The form chooser of IXC-013 with the companion rows `form_rows` and `skill_rows`, and `skill_strings`.
fn form_source(form_rows: &str, skill_rows: &str, skill_strings: &str) -> MemorySource {
    let mut source = extras_source();
    let manifest = cs_profile::MANIFEST_ID;
    let text = String::from_utf8(source.read(manifest, 32768).unwrap()).unwrap();
    source.insert(
        manifest,
        text.replace("'item_extras_ui'", "'item_extras_ui','skills'"),
    );
    source.insert("profile/skills.toml", "");
    let mut strings = String::from_utf8(source.read("strings/en/ixc.toml", 32768).unwrap()).unwrap();
    strings.push_str(
        "\"ixc.form.group\"='Level {level}'\n\"ixc.form.confirm_text\"='Take this form?'\n\
         \"ixc.fixture.form_a\"='Form A'\n\"ixc.fixture.form_b\"='Form B'\n",
    );
    source.insert("strings/en/ixc.toml", strings);
    source.insert(
        "strings/en/skills.toml",
        format!("\"skills.class.offer\"='Offer'\n\"skills.fixture\"='Fixture'\n{skill_strings}"),
    );
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    let list = "kind='list'\nfont={role='ui',size=12}";
    register(
        &mut source,
        &mut registry,
        FORM,
        "[]",
        "[0,0,220,160]",
        &[
            ("list_group", "[5,5,105,120]", list),
            ("list_form", "[110,5,215,120]", list),
            ("btn_ok", "[10,125,70,150]", "kind='button'"),
            ("btn_close", "[150,125,210,150]", "kind='button'"),
        ],
    );
    source.insert(layout::registry::ASSET_ID, registry);
    companion_table(&mut source, "form_choices", form_rows);
    companion_table(&mut source, "skills", skill_rows);
    source
}

fn form_selected(front: &FrontRuntime) -> Option<usize> {
    let tree = window_tree(front, FORM);
    let ControlState::List(list) = &tree.node(control(front, FORM, "list_form")).unwrap().control else {
        unreachable!("list_form is a list");
    };
    list.selected()
}

// A press below the rows of `list_form` moves the keyboard to the form list, where Down selects the next row.
fn focus_form_list(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    let [left, _, _, bottom] = window_tree(front, FORM)
        .node(control(front, FORM, "list_form"))
        .unwrap()
        .rect;
    let below_rows = CursorPosition {
        x: f64::from(left + 12),
        y: f64::from(bottom - 4),
    };
    click_at(front, clock, below_rows, MouseButton::Left);
    assert_eq!(form_selected(front), None);
}

// Selects form row `row` with Down, presses `btn_ok` and answers Yes.
fn confirm_form(front: &mut FrontRuntime, clock: &mut FrameLoop, row: usize) {
    named_key(front, clock, KeyCode::ArrowDown, NamedKey::ArrowDown);
    assert_eq!(form_selected(front), Some(row));
    ui_click(front, clock, FORM, "btn_ok");
    assert_eq!(box_text(front), "Take this form?");
    answer(front, clock, BoxAnswer::Yes);
}

fn hud_lines(front: &FrontRuntime, text: &str) -> usize {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .filter(|line| line.text == text)
        .count()
}

fn form_chosen(recording: &Recording) -> Vec<M> {
    sent(recording)
        .into_iter()
        .filter(|message| matches!(message, M::FormChoose { .. }))
        .collect()
}

// IXC-013 through the front end: Yes runs SKC-040's checks for the row's skill aimed at the own player. A refused
// check prints the skill refusal and sends no `FormChoose`; `known` is skipped, so a skill the player could not
// learn yet still sends the choice.
#[test]
fn t_ixc_03_yes_runs_the_skill_checks_with_known_skipped() {
    use cs_client::session::m13::FormChoiceCloseReason;

    let source = form_source(
        "[[row]]\nid=1\nlist=3\nname='ixc.fixture.form_a'\ngroup=1\nskill=501\n\
         [[row]]\nid=2\nlist=3\nname='ixc.fixture.form_b'\ngroup=1\nskill=502\n",
        "[[row]]\nid=501\nname='skills.fixture'\naim='self'\nmp_cost=10000\n\
         [[row]]\nid=502\nname='skills.fixture'\naim='self'\nrequired=90\n",
        "\"skills.messages.mp\"='MP {name}'\n\"skills.messages.known\"='Known {name}'\n",
    );
    let open = ServerMessage::FormChoiceOpen {
        token: 6,
        list: 3,
        skill: 9,
        rows: vec![1, 2],
    };
    let script = on(
        WorldScript::new(OWN),
        ClientMessage::Emote { action: 90 },
        vec![open],
    );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, fixture_tables);
    frames(&mut front, &mut clock, 4);
    send_signal(&mut front, &mut clock, 90);
    assert!(shown(&front, FORM));

    // Form A's skill needs more mana than the player has: the refusal prints and nothing is sent.
    focus_form_list(&mut front, &mut clock);
    confirm_form(&mut front, &mut clock, 0);
    assert_eq!(hud_lines(&front, "MP Fixture"), 1);
    assert!(form_chosen(&recording).is_empty());
    assert!(shown(&front, FORM), "a refused check leaves the window open");
    // Form B's skill is above the player's level: `known` is skipped, so the choice goes out.
    confirm_form(&mut front, &mut clock, 1);
    assert_eq!(hud_lines(&front, "Known Fixture"), 0);
    assert!(matches!(
        form_chosen(&recording).as_slice(),
        [M::FormChoose { token: 6, row: 2, .. }]
    ));
    assert!(!sent(&recording).iter().any(|message| matches!(
        message,
        M::FormChoiceClose {
            reason: FormChoiceCloseReason::Closed,
            ..
        }
    )));
}

// IXC-013, SKC-040, SKC-046: at Yes every refusal prints its `skills.messages.<check>` text. A skill whose
// `affects` leaves out the player prints the target refusal; a status the player already holds prints the
// repeat refusal now that `skills.messages.repeat` is defined. Aimed at the player, a ground or own-status skill
// neither aims nor picks: its choice goes out.
#[test]
fn t_ixc_03_yes_prints_each_refusal_and_aims_every_skill_at_the_player() {
    use cs_client::session::skills::StatusEntry;
    use cs_formats::table::{NoResolver, Table, TableBuilder};

    let form_rows: String = [(1, 503), (2, 504), (3, 505), (4, 506)]
        .into_iter()
        .map(|(id, skill)| {
            format!("[[row]]\nid={id}\nlist=3\nname='ixc.fixture.form_a'\ngroup=1\nskill={skill}\n")
        })
        .collect();
    let mut source = form_source(
        &form_rows,
        "[[row]]\nid=503\nname='skills.fixture'\naim='target'\naffects='enemies'\n\
         [[row]]\nid=504\nname='skills.fixture'\naim='self'\n\
         [[row]]\nid=505\nname='skills.fixture'\naim='ground'\nrange_mode='unlimited'\n\
         [[row]]\nid=506\nname='skills.fixture'\naim='own_status'\n",
        "\"skills.messages.bad_target\"='Wrong target {name}'\n\"skills.messages.repeat\"='Repeat {name}'\n",
    );
    companion_table(
        &mut source,
        "skill_effects",
        "[[row]]\nskill=504\norder=0\nkind='status'\nstatus=7\n",
    );
    let open = ServerMessage::FormChoiceOpen {
        token: 6,
        list: 3,
        skill: 9,
        rows: vec![1, 2, 3, 4],
    };
    let held = ServerMessage::StatusUpdate {
        full: true,
        set: vec![StatusEntry {
            instance: 81,
            status: 7,
            skill: Some(504),
            item: None,
            beneficial: true,
            remaining: Some(30.0),
            total: Some(30.0),
            cancellable: true,
            form: None,
            extended: false,
        }],
        removed: vec![],
    };
    let ground = M::FormChoose {
        seq: 0,
        token: 6,
        row: 3,
    };
    let status = M::FormChoose {
        seq: 1,
        token: 6,
        row: 4,
    };
    let script = on(
        WorldScript::new(OWN).at(1, held),
        ClientMessage::Emote { action: 90 },
        vec![open],
    );
    let script = on(script, ground.clone(), vec![ack(0, ItemCode::Failed)]);
    let script = on(script, status.clone(), vec![ack(1, ItemCode::Failed)]);
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
        fixture_tables(content);
        let engine = engine_tables().unwrap();
        let mut builder = TableBuilder::new(engine.get("statuses").unwrap());
        assert!(
            builder.push_row(
                RowInput::new(())
                    .with("id", 7_u16)
                    .with("key", "fixture")
                    .with("repeat_friendly", "refuse"),
            )
        );
        content.tables.insert(
            "statuses".into(),
            Table::from_bytes(builder.finish(&NoResolver).unwrap().bytes()).unwrap(),
        );
    });
    frames(&mut front, &mut clock, 4);
    send_signal(&mut front, &mut clock, 90);
    assert!(shown(&front, FORM));
    focus_form_list(&mut front, &mut clock);

    confirm_form(&mut front, &mut clock, 0);
    assert_eq!(hud_lines(&front, "Wrong target Fixture"), 1);
    confirm_form(&mut front, &mut clock, 1);
    assert_eq!(hud_lines(&front, "Repeat Fixture"), 1);
    assert!(form_chosen(&recording).is_empty());

    confirm_form(&mut front, &mut clock, 2);
    assert_eq!(form_chosen(&recording), std::slice::from_ref(&ground));
    assert!(front.ground_aim().is_none());
    run_until(&mut front, &mut clock, |front| {
        front
            .ui
            .windows
            .named_window(FORM)
            .is_some_and(|id| !item_core(front).locked(id))
    });
    confirm_form(&mut front, &mut clock, 3);
    assert_eq!(form_chosen(&recording), [ground, status]);
    assert!(shown(&front, FORM));
}

#[path = "service_tips.rs"]
mod service_tips;
