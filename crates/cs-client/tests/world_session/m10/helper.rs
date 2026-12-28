//! Headless guide and helper acceptance coverage against the world stub.

use super::*;
use crate::movement_session_from;
use cs_client::{front::FrontRuntime, settings::store::SettingsStore};
use cs_engine::frame::FrameLoop;
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, KeyCode, MouseButton, TextEvent};
use cs_ui::draw::{UiDrawList, UiTexture};

fn guide_source(
    windows: &[(&str, &str)],
    helper: &str,
    journal: &str,
    bindings: &str,
) -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;
    let mut source = npc_source(&[])
        .with(cs_profile::MANIFEST_ID, "name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui']")
        .with(cs_profile::engine::controls::BINDINGS_FILE, bindings)
        .with("profile/ui/helper.toml", helper)
        .with("profile/ui/quests_party.toml", journal);
    let registry = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut entries: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    for (name, nodes) in windows {
        let asset = format!("ui/m10/{name}.cslayout");
        entries
            .entry((*name).to_owned())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .unwrap()
            .insert("layout".into(), asset.clone().into());
        source.insert(asset, format!("format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[100,100,500,400]\n{nodes}"));
    }
    let hud_strings = "strings/en/hud.toml";
    let bytes = source.read(hud_strings, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    hud.insert("hud.money.bonus".into(), "Coin multiplier {times}".into());
    source.insert(hud_strings, toml::to_string(&hud).unwrap());
    source.with(registry, toml::to_string(&entries).unwrap())
        .with("fonts/guide-fixture.ttf", include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf").as_slice())
        .with("strings/en/guide.toml", r#"
"guide.long" = "A|B|\nVeryveryveryverylongword"
"guide.page" = "First<br> Second line with several words<br>Veryveryveryverylongword<image=tex/help-one.ktx2><br>After<image=tex/help-two.ktx2>"
"guide.notice_tip" = "Read the guide"
"#)
        .with("strings/en/town.toml", "\"town.result.cooldown\" = \"Wait before returning\"")
        .with("strings/en/quests.toml", "\"quests.help.faq_title\" = \"Find a topic\"\n\"quests.help.none\" = \"No results\"")
}

pub(super) fn tap(front: &mut FrontRuntime, clock: &mut FrameLoop, key: KeyCode) {
    use cs_platform::input::{KeyEvent, LogicalKey, NamedKey, PhysicalKey};
    let logical = match key {
        KeyCode::Escape => LogicalKey::Named(NamedKey::Escape),
        KeyCode::ArrowDown => LogicalKey::Named(NamedKey::ArrowDown),
        KeyCode::ArrowUp => LogicalKey::Named(NamedKey::ArrowUp),
        KeyCode::Enter => LogicalKey::Named(NamedKey::Enter),
        KeyCode::Tab => LogicalKey::Named(NamedKey::Tab),
        _ => LogicalKey::Character("fixture".into()),
    };
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(key),
            logical: logical.clone(),
            location: Default::default(),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

pub(super) fn pointer(
    front: &mut FrontRuntime,
    clock: &mut FrameLoop,
    [x, y]: [f64; 2],
    button: MouseButton,
) {
    let position = CursorPosition { x, y };
    front.queue_input(InputEvent::CursorMoved(position));
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::MouseButton {
            button,
            state,
            position,
            synthetic: false,
        });
        clock.run(front);
    }
}

fn kind_node<'a>(front: &'a FrontRuntime, name: &str, path: &str) -> &'a cs_ui::tree::UiNode {
    let tree = &front
        .ui
        .windows
        .window(front.ui.windows.named_window(name).unwrap())
        .unwrap()
        .tree;
    tree.node(tree.find(path.split('/')).unwrap()).unwrap()
}

fn show(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str) {
    let id = front.ui.windows.named_window(name).unwrap();
    front.ui.windows.show(id, false);
    clock.run(front);
}

fn finish_character_store(front: &mut FrontRuntime, path: &std::path::Path) {
    let defaults = cs_profile::Profile::defaults(
        &cs_profile::engine::profile_schema().unwrap(),
        &cs_profile::engine::engine_tables().unwrap(),
    );
    let mut store = SettingsStore::open(path, &defaults, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    assert!(store.character_ready());
    front.install_settings_store(store);
}

const MAP: &str = r#"
[[root.children]]
kind = 'window'
id = 'overview'
rect = [0,35,390,300]
[[root.children.children]]
kind = 'area'
area_kind = 'group'
id = 'link'
rect = [20,30,200,140]
[[root.children.children]]
kind = 'image'
id = 'highlight'
rect = [20,30,200,140]
[[root.children]]
kind = 'window'
id = 'local'
rect = [0,35,390,300]
[[root.children.children]]
kind = 'area'
area_kind = 'group'
id = 'area'
rect = [20,20,340,220]
[[root.children]]
kind = 'area'
area_kind = 'group'
id = 'area_notes'
rect = [30,70,350,270]
[[root.children]]
kind = 'text'
id = 'txt_page'
font = {role='ui', size=12}
rect = [10,5,120,28]
[[root.children]]
kind = 'button'
id = 'btn_close'
rect = [340,5,380,28]
[[root.children]]
kind = 'button'
id = 'btn_page_list'
rect = [120,5,155,28]
[[root.children]]
kind = 'window'
id = 'grp_page_list'
rect = [110,30,280,125]
[[root.children.children]]
kind = 'list'
id = 'list_pages'
font = {role='ui', size=12}
rect = [0,0,170,95]
[[root.children]]
kind = 'button'
id = 'btn_finder'
rect = [155,5,190,28]
[[root.children]]
kind = 'text'
id = 'txt_finder'
font = {role='ui', size=12}
rect = [195,5,330,28]
[[root.children]]
kind = 'window'
id = 'grp_finder'
rect = [190,30,330,125]
[[root.children.children]]
kind = 'text'
id = 'txt_find_0'
font = {role='ui', size=12}
rect = [0,0,130,22]
[[root.children.children]]
kind = 'text'
id = 'txt_find_1'
font = {role='ui', size=12}
rect = [0,23,130,45]
[[root.children]]
kind = 'window'
id = 'grp_note_edit'
rect = [0,0,95,68]
[[root.children.children]]
kind = 'entry'
id = 'edit_note'
font = {role='ui',size=12}
rect = [0,0,95,30]
[[root.children.children]]
kind = 'button'
id = 'btn_save'
rect = [0,32,28,48]
[[root.children.children]]
kind = 'button'
id = 'btn_cancel'
rect = [30,32,58,48]
[[root.children.children]]
kind = 'button'
id = 'btn_revise'
rect = [0,32,28,48]
[[root.children.children]]
kind = 'button'
id = 'btn_delete'
rect = [30,32,58,48]
[[root.children.children]]
kind = 'button'
id = 'btn_kind'
rect = [60,32,92,48]
[[root.children]]
kind = 'window'
id = 'grp_kind'
rect = [0,0,32,40]
[[root.children.children]]
kind = 'button'
id = 'choice'
rect = [0,0,30,20]
[[root.children]]
kind = 'window'
id = 'grp_note_tip'
rect = [0,0,110,26]
[[root.children.children]]
kind = 'text'
id = 'txt_note'
font = {role='ui',size=12}
rect = [0,0,110,26]
"#;

const MAP_PROFILE: &str = r#"
[hlp.world_map]
max_notes=1
open=[{zones=[14], page=2}]
links=[{area='overview/link', highlight='overview/highlight', page=2}]
note_kinds=[
    {kind=0,image='tex/pin.ktx2',size=14,button='unused'},
    {kind=1,image='tex/star.ktx2',size=18,button='choice'},
]
find_arrow={frames=['tex/arrow.ktx2'],step=0.2,size=18}
"#;

fn map_tables(content: &mut cs_client::front::roles::FrontContent) {
    add_quest_table(
        content,
        "world_map_pages",
        r#"
[[row]]
id=1
kind='world'
title='fixture.title'
group='overview'
list_order=0
npc_marks=false
[[row]]
id=2
kind='zone'
title='fixture.warp'
group='local'
area='local/area'
world=[-100.0,-50.0,100.0,50.0]
zones=[14]
list_order=2
npc_marks=true
minimap_zones=[14]
"#,
    );
    add_quest_table(
        content,
        "world_map_finds",
        r#"
[[row]]
id=1
page=2
name='fixture.warp'
kind='npc'
x=0.0
z=0.0
[[row]]
id=2
page=2
name='fixture.title'
kind='monster'
x=-10.0
z=20.0
[[row]]
id=3
page=2
name='fixture.title'
kind='monster'
x=5.0
z=-20.0
"#,
    );
}

fn map_marker(front: &mut FrontRuntime, id: &str) -> Vec<[f32; 4]> {
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    draw.quads
        .into_iter()
        .filter_map(|quad| match quad.texture {
            UiTexture::MappedAsset { id: asset, .. } | UiTexture::Asset(asset) if asset == id => {
                Some(quad.rect)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn t_hlp_07_world_map_open_page_list_overview_and_finder() {
    let source = guide_source(
        &[("world_map", MAP)],
        MAP_PROFILE,
        "",
        "bind=[{action='hud.world_map',keys=['F10']}]",
    );
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, map_tables);
    tap(&mut front, &mut clock, KeyCode::F10);
    assert_eq!(text_control(&front, "world_map", "txt_page"), "Practice field");
    ui_click(&mut front, &mut clock, "world_map", "btn_finder");
    assert_eq!(
        text_control(&front, "world_map", "grp_finder/txt_find_0"),
        "Field work"
    );
    assert_eq!(
        text_control(&front, "world_map", "grp_finder/txt_find_1"),
        "Practice field"
    );
    tap(&mut front, &mut clock, KeyCode::ArrowDown);
    assert_eq!(text_control(&front, "world_map", "txt_finder"), "Field work");
    assert_eq!(map_marker(&mut front, "tex/arrow.ktx2").len(), 2);
    // HLP-064 (Q-2137): the page list opens on row 0, the world page, whatever page is shown.
    ui_click(&mut front, &mut clock, "world_map", "btn_page_list");
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert_eq!(text_control(&front, "world_map", "txt_page"), "Field work");
    assert!(map_marker(&mut front, "tex/arrow.ktx2").is_empty());
    let link = point(&front, "world_map", "overview/link", [0.5, 0.5]);
    pointer(&mut front, &mut clock, link, MouseButton::Left);
    assert_eq!(text_control(&front, "world_map", "txt_page"), "Practice field");
    let area = point(&front, "world_map", "local/area", [0.5, 0.5]);
    pointer(&mut front, &mut clock, area, MouseButton::Right);
    assert_eq!(text_control(&front, "world_map", "txt_page"), "Field work");
}

#[test]
fn t_hlp_07_world_map_hides_all_and_restores_hud_and_previous_minimap() {
    let minimap = children(&[("Img_MiniMap", "image", [0, 0, 160, 130])]);
    let mut source = guide_source(
        &[("world_map", MAP), ("minimap", &minimap), ("hp_bar", ""), ("task_bar_sub", "")],
        MAP_PROFILE,
        "",
        "bind=[{action='hud.world_map',keys=['F10']},{action='hide_all',keys=['F9']},{action='hud.minimap',keys=['F8']},{action='window:task_bar_sub',keys=['F7']}]",
    )
    .with(cs_profile::MANIFEST_ID, "name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','ui']")
    .with("profile/ui.toml", "hide_all.restore = [{window='hp_bar'}, {window='minimap'}]");
    use cs_profile::ProfileSource;
    let path = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut registry: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    for (window, style) in [("hp_bar", "keep_on_hide_all"), ("world_map", "hides_others")] {
        registry[window]
            .as_table_mut()
            .unwrap()
            .insert("styles".into(), vec![style].into());
    }
    source.insert(path, toml::to_string(&registry).unwrap());
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, map_with_minimap);
    front.resize_ui([1920, 1080], cs_ui::placement::UiScale::resolve(Some(1.0), 1.0));
    for (map_was_shown, hud_was_hidden) in [(true, false), (false, false), (false, true)] {
        if visible(&front, "minimap") != map_was_shown {
            tap(&mut front, &mut clock, KeyCode::F8);
        }
        assert_eq!(visible(&front, "minimap"), map_was_shown);
        tap(&mut front, &mut clock, KeyCode::F7);
        assert!(visible(&front, "task_bar_sub"));
        if hud_was_hidden {
            tap(&mut front, &mut clock, KeyCode::F9);
            assert!(!visible(&front, "hp_bar"));
        }
        tap(&mut front, &mut clock, KeyCode::F10);
        front.resize_ui([1920, 1080], cs_ui::placement::UiScale::resolve(Some(1.25), 1.0));
        clock.run(&mut front);
        assert_eq!(
            front
                .ui
                .windows
                .visible()
                .map(|(_, ui)| ui.name())
                .collect::<Vec<_>>(),
            ["world_map"]
        );
        tap(&mut front, &mut clock, KeyCode::F9);
        assert_eq!(
            front
                .ui
                .windows
                .visible()
                .map(|(_, ui)| ui.name())
                .collect::<Vec<_>>(),
            ["world_map"]
        );
        tap(&mut front, &mut clock, KeyCode::Escape);
        assert!(!visible(&front, "world_map"));
        assert!(visible(&front, "hp_bar"));
        assert!(!visible(&front, "task_bar_sub"));
        assert_eq!(visible(&front, "minimap"), map_was_shown);
        front.resize_ui([1920, 1080], cs_ui::placement::UiScale::resolve(Some(1.0), 1.0));
    }
}

/// HLP-068 with UIS-023, WKC-020 and WKC-050, at 1280 × 720: closing the world map restores an explicit
/// `ui.hide_all.restore` list that names `war_timer` and an `event_strip_<style>` window. The windows shown after the
/// close are the listed ones that showed before it: with no timer and no strip item the restore shows neither the
/// timer template's own window nor the strip entry's own window, and a live timer shows again.
#[test]
fn t_hlp_07_world_map_close_restores_no_empty_timer_or_strip_window() {
    const TIMER: &str =
        "[[root.children]]\nid='str_time'\nkind='text'\nrect=[0,0,80,14]\nfont={role='ui',size=12}\n";
    const RESTORED: [&str; 3] = ["hp_bar", "war_timer", "event_strip_quest"];
    let mut source = guide_source(
        &[("world_map", MAP), ("war_timer", TIMER), ("event_strip_quest", "")],
        MAP_PROFILE,
        "",
        "bind=[{action='hud.world_map',keys=['F10']}]",
    )
    .with(cs_profile::MANIFEST_ID, "name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','ui']")
    .with(
        "profile/ui.toml",
        "hide_all.restore = [{window='hp_bar'}, {window='war_timer'}, {window='event_strip_quest'}]",
    );
    use cs_profile::ProfileSource;
    let path = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut registry: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    registry["world_map"]
        .as_table_mut()
        .unwrap()
        .insert("styles".into(), vec!["hides_others"].into());
    registry["war_timer"]
        .as_table_mut()
        .unwrap()
        .insert("template".into(), true.into());
    source.insert(path, toml::to_string(&registry).unwrap());
    let script = WorldScript::new(OWN).on_send(
        ClientMessage::Emote { action: 1 },
        [(
            0,
            ServerMessage::Timer {
                slot: 0,
                kind: 1,
                seconds: Some(600),
                value: None,
            },
        )],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        map_tables(content);
        add_quest_table(
            content,
            "timer_kinds",
            "[[row]]\nid=1\nformat='minutes_seconds'\nhidden_by=[]",
        );
    });
    front.resize_ui([1280, 720], cs_ui::placement::UiScale::resolve(Some(1.0), 1.0));
    clock.run(&mut front);
    let shown = |front: &FrontRuntime| {
        let mut names: Vec<_> = front
            .ui
            .windows
            .visible()
            .map(|(_, window)| window.name().to_owned())
            .collect();
        names.sort();
        names
    };
    for live_timer in [false, true] {
        if live_timer {
            front.send_world(ClientMessage::Emote { action: 1 }).unwrap();
            clock.run(&mut front);
        }
        let before = shown(&front);
        assert!(before.iter().any(|name| name == "hp_bar"), "{before:?}");
        assert_eq!(
            before.iter().any(|name| name == "war_timer"),
            live_timer,
            "{before:?}"
        );
        assert!(
            !before.iter().any(|name| name == "event_strip_quest"),
            "{before:?}"
        );
        tap(&mut front, &mut clock, KeyCode::F10);
        assert_eq!(shown(&front), ["world_map"]);
        tap(&mut front, &mut clock, KeyCode::Escape);
        clock.run(&mut front);
        let expected: Vec<_> = before
            .iter()
            .filter(|name| RESTORED.contains(&name.as_str()))
            .cloned()
            .collect();
        assert_eq!(shown(&front), expected, "live timer {live_timer}");
    }
}

fn map_with_minimap(content: &mut cs_client::front::roles::FrontContent) {
    map_tables(content);
    add_quest_table(
        content,
        "zones",
        "[[row]]\nid=14\nname='fixture.title'\nlabel='fixture.title'\nzone='zones/a.cszone'\nenvironment='env/a.csenv'\nminimap='tex/region.ktx2'",
    );
}

#[test]
fn t_hlp_07_world_map_gm_double_click_sends_displayed_tenths() {
    let mut source = guide_source(&[("world_map", MAP)], MAP_PROFILE, "", "bind=[]");
    use cs_profile::ProfileSource;
    let path = cs_profile::engine::hud::FILE;
    let hud = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    source.insert(path, hud.replace("coords.z_sign = 1", "coords.z_sign = -1"));
    let (mut front, mut clock, recording) = movement_session_from(WorldScript::new(OWN), &source, map_tables);
    front.input.world.gm_level = 2;
    show(&mut front, &mut clock, "world_map");
    let where_to = point(&front, "world_map", "local/area", [0.6032, 0.24625]);
    pointer(&mut front, &mut clock, where_to, MouseButton::Left);
    pointer(&mut front, &mut clock, where_to, MouseButton::Left);
    assert!(
        recording.requests().iter().any(|entry| {
            matches!(&entry.request, cs_client::session::stub::WorldRequest::World(
            cs_client::session::messages::ClientMessage::GmCommand { line }
        ) if line == "goto 14 20.6 25.3")
        }),
        "{:?}",
        recording.requests()
    );
}

#[test]
fn hlp_066_world_map_marks_use_map_mark_and_quest_map_uses_show_point() {
    let quest_map = children(&[
        ("img_map", "image", [20, 20, 340, 220]),
        ("img_point", "image", [0, 0, 8, 8]),
    ]);
    let source = guide_source(
        &[("world_map", MAP), ("quest_map", &quest_map)],
        &format!("{MAP_PROFILE}\nnpc_mark={{image='tex/field-npc.ktx2',size=12}}"),
        "",
        "bind=[{action='hud.world_map',keys=['F10']}]",
    );
    let mut script = WorldScript::new(OWN);
    for location in [1u16, 2] {
        script = script.on_send(
            ClientMessage::Emote { action: location },
            [(
                0,
                ServerMessage::QuestMapOpen {
                    location: location.into(),
                },
            )],
        );
    }
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        map_tables(content);
        add_quest_table(
            content,
            "quest_locations",
            r#"
[[row]]
id=1
template=7
kind='npc'
zone=14
points=[{nation=0,x=-50.0,z=0.0}]
show_point=false
map_mark=true
[[row]]
id=2
template=7
kind='npc'
zone=14
points=[{nation=0,x=0.0,z=0.0}]
show_point=true
map_mark=false
[[row]]
id=3
template=7
kind='npc'
zone=14
points=[{nation=0,x=50.0,z=0.0}]
show_point=false
"#,
        );
        add_quest_table(
            content,
            "quest_maps",
            "[[row]]\nid=14\nimage='tex/field-map.ktx2'\narea=[-100.0,-50.0,100.0,50.0]\nzones=[14]",
        );
    });
    tap(&mut front, &mut clock, KeyCode::F10);
    let markers = map_marker(&mut front, "tex/field-npc.ktx2");
    assert_eq!(markers.len(), 2);
    for ([l, t, r, b], u) in markers.into_iter().zip([0.25, 0.75]) {
        assert_eq!(
            [f64::from((l + r) / 2.0), f64::from((t + b) / 2.0)],
            point(&front, "world_map", "local/area", [u, 0.5])
        );
    }

    for (action, show) in [(1, false), (2, true)] {
        front.send_world(ClientMessage::Emote { action }).unwrap();
        clock.run(&mut front);
        assert!(visible(&front, "quest_map"));
        assert_eq!(visible_control(&front, "quest_map", "img_point"), show);
    }
}

/// T-NQP-05 (Q-1674): the quest map's pin and player arrow are projected into the `img_map` rectangle only. Moving
/// the window or changing the minimap zoom leaves them where they were over the picture; moving the picture's
/// rectangle moves them with it.
#[test]
fn t_nqp_05_quest_map_pin_and_arrow_follow_only_the_map_image() {
    const ARROW: u32 = 0xff12_3321;
    let quest_map = children(&[
        ("img_map", "image", [20, 20, 340, 220]),
        ("img_point", "image", [0, 0, 8, 8]),
    ]);
    let minimap = children(&[
        ("Img_MiniMap", "image", [0, 0, 160, 130]),
        ("Btn_ZoomIn", "button", [0, 132, 30, 154]),
    ]);
    let mut source = guide_source(
        &[
            ("world_map", MAP),
            ("quest_map", &quest_map),
            ("minimap", &minimap),
        ],
        MAP_PROFILE,
        &format!("[nqp.map]\narrow_colour={ARROW}"),
        "bind=[]",
    );
    use cs_profile::ProfileSource;
    let path = cs_profile::engine::hud::FILE;
    let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    hud.insert(
        "minimap".into(),
        toml::Value::Table("zoom=1.0\nzoom_step=2.0".parse().unwrap()),
    );
    source.insert(path, toml::to_string(&hud).unwrap());
    let script = WorldScript::new(OWN).on_send(
        ClientMessage::Emote { action: 2 },
        [(0, ServerMessage::QuestMapOpen { location: 2 })],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        map_with_minimap(content);
        add_quest_table(
            content,
            "quest_locations",
            "[[row]]\nid=2\ntemplate=7\nkind='npc'\nzone=14\npoints=[{nation=0,x=90.0,z=-25.0}]\nshow_point=true",
        );
        add_quest_table(
            content,
            "quest_maps",
            "[[row]]\nid=14\nimage='tex/field-map.ktx2'\narea=[-60.0,-50.0,140.0,50.0]\nzones=[14]",
        );
    });
    front.send_world(ClientMessage::Emote { action: 2 }).unwrap();
    clock.run(&mut front);
    assert!(visible(&front, "quest_map"));
    assert!(visible_control(&front, "quest_map", "img_point"));
    // The pin's centre and the arrow's corners, each relative to the picture's top-left, and the picture's rect.
    let measure = |front: &mut FrontRuntime| {
        let image = kind_node(front, "quest_map", "img_map").rect;
        let [l, t, r, b] = kind_node(front, "quest_map", "img_point").rect;
        let pin = [(l + r) / 2 - image[0], (t + b) / 2 - image[1]];
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        let origin = image.map(|edge| edge as f32);
        let arrow: Vec<[f32; 6]> = draw
            .quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::SolidTriangle && quad.colour == ARROW)
            .map(|quad| {
                let [x, y, a, c] = quad.rect;
                let [d, e, ..] = quad.uv;
                [
                    x - origin[0],
                    y - origin[1],
                    a - origin[0],
                    c - origin[1],
                    d - origin[0],
                    e - origin[1],
                ]
            })
            .collect();
        (image, pin, arrow)
    };
    let close = |a: &[[f32; 6]], b: &[[f32; 6]]| {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(a, b)| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3))
    };
    let (image, pin, arrow) = measure(&mut front);
    // x 90 is 0.75 across [-60, 140]; z -25 is 0.25 down [-50, 50].
    assert_eq!(pin, [240, 50]);
    assert_eq!(arrow.len(), 2, "the player arrow is drawn");

    // Moving the window: same place over the picture.
    let map = front.ui.windows.named_window("quest_map").unwrap();
    let [left, top, ..] = front.ui.windows.window(map).unwrap().rect();
    front.ui.windows.move_to(map, [left + 37, top + 23]);
    clock.run(&mut front);
    let (moved, moved_pin, moved_arrow) = measure(&mut front);
    assert_eq!(moved[0..2], [image[0] + 37, image[1] + 23]);
    assert_eq!(moved_pin, pin);
    assert!(close(&moved_arrow, &arrow), "{moved_arrow:?} != {arrow:?}");

    // Changing the minimap zoom: unchanged.
    let mut zone = crate::linked_zone("fixture");
    zone.header.map_min = [-100.0, -50.0];
    zone.header.map_max = [100.0, 50.0];
    front.update_hud_zone(14, &zone, [0.0; 3]);
    front.ui.windows.move_to(map, [500, 380]);
    show(&mut front, &mut clock, "minimap");
    let region = |front: &mut FrontRuntime| {
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        draw.quads
            .iter()
            .filter(|quad| quad.texture.asset_id() == Some("tex/region.ktx2"))
            .map(|quad| (quad.rect, quad.uv))
            .collect::<Vec<_>>()
    };
    let before = region(&mut front);
    assert!(!before.is_empty());
    let (_, pin, arrow) = measure(&mut front);
    ui_click_dynamic(&mut front, &mut clock, "minimap", "Btn_ZoomIn");
    assert_ne!(region(&mut front), before, "the minimap zoom changed");
    let (_, zoomed_pin, zoomed_arrow) = measure(&mut front);
    assert_eq!(zoomed_pin, pin);
    assert!(close(&zoomed_arrow, &arrow), "{zoomed_arrow:?} != {arrow:?}");

    // Moving and shrinking the picture's rectangle inside the window: the projection follows it.
    let (image, ..) = measure(&mut front);
    let [l, t, ..] = image;
    let smaller = [l + 15, t + 10, l + 15 + 160, t + 10 + 100];
    let window = front.ui.windows.window_mut(map).unwrap();
    let node = window.tree.find(["img_map"]).unwrap();
    cs_ui::controls::image::set_rect(&mut window.tree, node, smaller);
    clock.run(&mut front);
    let (image, pin, arrow) = measure(&mut front);
    assert_eq!(image, smaller);
    assert_eq!(pin, [120, 25]);
    assert_eq!(arrow.len(), 2);
    assert!(!close(&arrow, &zoomed_arrow), "the arrow follows the picture");
}

#[test]
fn hlp_062_centres_a_tall_world_map_at_the_top_edge_each_time_it_opens() {
    let source = guide_source(
        &[("world_map", MAP)],
        MAP_PROFILE,
        "",
        "bind=[{action='hud.world_map',keys=['F10']},{action='window_open:world_map',keys=['F11']}]",
    );
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, |content| {
        map_tables(content);
        content
            .layouts
            .get_mut("ui/m10/world_map.cslayout")
            .unwrap()
            .root
            .rect = [100, 100, 500, 870];
    });
    tap(&mut front, &mut clock, KeyCode::F10);
    let map = front.ui.windows.named_window("world_map").unwrap();
    assert_eq!(front.ui.windows.window(map).unwrap().rect(), [312, 0, 712, 770]);

    front.ui.windows.move_to(map, [25, 40]);
    tap(&mut front, &mut clock, KeyCode::F10);
    assert!(!visible(&front, "world_map"));
    tap(&mut front, &mut clock, KeyCode::F11);
    assert_eq!(front.ui.windows.window(map).unwrap().rect(), [312, 0, 712, 770]);
}

#[test]
fn hlp_069_world_map_gm_move_sends_displayed_z_truncated_to_tenths() {
    for (setting, expected) in [
        ("", "goto 14 12.5 13.7"),
        ("coords.z_sign = -1", "goto 14 12.5 -13.7"),
    ] {
        let source = guide_source(&[("world_map", MAP)], MAP_PROFILE, "", "bind=[]").with(
            cs_profile::engine::hud::FILE,
            cs_testdata::hud::HUD.replace("coords.z_sign = 1", setting),
        );
        let (mut front, mut clock, recording) =
            movement_session_from(WorldScript::new(OWN), &source, map_tables);
        front.input.world.gm_level = 2;
        show(&mut front, &mut clock, "world_map");
        let target = point(&front, "world_map", "local/area", [0.5625, 0.6375]);
        pointer(&mut front, &mut clock, target, MouseButton::Left);
        pointer(&mut front, &mut clock, target, MouseButton::Left);
        let commands: Vec<_> = recording
            .messages()
            .into_iter()
            .filter_map(|entry| match entry.message {
                ClientMessage::GmCommand { line } => Some(line),
                _ => None,
            })
            .collect();
        assert_eq!(commands, [expected]);
    }
}

#[test]
fn t_hlp_08_note_editor_and_durable_character_round_trip() {
    let source = guide_source(&[("world_map", MAP)], MAP_PROFILE, "", "bind=[]");
    let root = tempfile::tempdir().unwrap();
    let start = || movement_session_from(WorldScript::new(OWN), &source, map_tables);
    let (mut front, mut clock, _) = start();
    finish_character_store(&mut front, root.path());
    show(&mut front, &mut clock, "world_map");
    let point = point(&front, "world_map", "area_notes", [0.31, 0.25]);
    pointer(&mut front, &mut clock, point, MouseButton::Left);
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(map_marker(&mut front, "tex/pin.ktx2").is_empty());
    pointer(&mut front, &mut clock, point, MouseButton::Left);
    let prefix = "x".repeat(39);
    front.queue_input(InputEvent::Text(TextEvent::CompositionCommit(format!(
        "{prefix}é"
    ))));
    clock.run(&mut front);
    assert_eq!(
        text_control(&front, "world_map", "grp_note_edit/edit_note"),
        prefix
    );
    ui_click(&mut front, &mut clock, "world_map", "grp_note_edit/btn_save");
    let first = map_marker(&mut front, "tex/pin.ktx2");
    assert_eq!(first.len(), 1);
    let elsewhere = self::point(&front, "world_map", "area_notes", [0.76, 0.33]);
    pointer(&mut front, &mut clock, elsewhere, MouseButton::Left);
    assert!(kind_node(&front, "world_map", "grp_note_edit").hidden);
    assert!(front.settings_store().quit_and_wait());
    drop(front);

    let (mut restarted, mut clock, _) = start();
    finish_character_store(&mut restarted, root.path());
    show(&mut restarted, &mut clock, "world_map");
    assert_eq!(map_marker(&mut restarted, "tex/pin.ktx2"), first);
    restarted.resize_ui([1100, 850], cs_ui::placement::UiScale::resolve(Some(1.25), 1.0));
    clock.run(&mut restarted);
    let point = self::point(&restarted, "world_map", "area_notes", [0.31, 0.25]);
    let resized = map_marker(&mut restarted, "tex/pin.ktx2");
    let [left, top, right, bottom] = *resized.first().unwrap();
    crate::assert_close((left + right) * 0.5, point[0] as f32);
    crate::assert_close((top + bottom) * 0.5, point[1] as f32);
    let map = restarted.ui.windows.named_window("world_map").unwrap();
    assert_eq!(
        restarted.ui.windows.focused(),
        Some(map),
        "visible windows: {:?}",
        restarted
            .ui
            .windows
            .visible()
            .map(|(_, window)| window.name())
            .collect::<Vec<_>>()
    );
    pointer(&mut restarted, &mut clock, point, MouseButton::Right);
    assert!(visible_control(&restarted, "world_map", "grp_note_edit"));
    assert_eq!(
        text_control(&restarted, "world_map", "grp_note_edit/edit_note"),
        prefix
    );
    ui_click(&mut restarted, &mut clock, "world_map", "grp_note_edit/btn_kind");
    let [l, t, r, b] = kind_node(&restarted, "world_map", "grp_kind/choice").rect;
    pointer(
        &mut restarted,
        &mut clock,
        [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0],
        MouseButton::Left,
    );
    ui_click(
        &mut restarted,
        &mut clock,
        "world_map",
        "grp_note_edit/btn_revise",
    );
    assert_eq!(map_marker(&mut restarted, "tex/star.ktx2").len(), 1);
    pointer(&mut restarted, &mut clock, point, MouseButton::Right);
    ui_click(
        &mut restarted,
        &mut clock,
        "world_map",
        "grp_note_edit/btn_delete",
    );
    assert!(map_marker(&mut restarted, "tex/star.ktx2").is_empty());
    clock.run(&mut restarted);
    assert_eq!(
        restarted
            .current_setting("state.map_notes")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

fn node(parent: &str, id: &str, kind: &str, rect: [i32; 4]) -> String {
    format!(
        "[[{parent}]]\nid={id:?}\nkind={kind:?}\nrect={rect:?}\n{}",
        match kind {
            "text" | "entry" | "list" => "font={role='ui',size=12}\n",
            "area" => "area_kind='fixture'\n",
            _ => "",
        }
    )
}

fn children(nodes: &[(&str, &str, [i32; 4])]) -> String {
    nodes
        .iter()
        .map(|(id, kind, rect)| node("root.children", id, kind, *rect))
        .collect()
}

fn point(front: &FrontRuntime, window: &str, path: &str, [u, v]: [f64; 2]) -> [f64; 2] {
    let [l, t, r, b] = kind_node(front, window, path).rect;
    [
        f64::from(l) + u * f64::from(r - l),
        f64::from(t) + v * f64::from(b - t),
    ]
}

fn visible_control(front: &FrontRuntime, window: &str, path: &str) -> bool {
    let tree = &front
        .ui
        .windows
        .window(front.ui.windows.named_window(window).unwrap())
        .unwrap()
        .tree;
    tree.find(path.split('/'))
        .is_some_and(|node| tree.is_visible(node))
}

const TABS: &str = r#"
[nqp.helper]
tabs = [
    {tab='quests',groups=['quests'],talk=[{nation=1,text='fixture.greeting',portrait=0}]},
    {tab='help',groups=['list'],talk=[{nation=1,text='fixture.title',portrait=0}]},
]
reopen={close='first_keep_talk',escape='first',other='keep',toggle_keep='keep',toggle='first'}
help_menu={template='list/topic',origin=[0,0],step=[0,25]}
"#;

fn journal_layout() -> String {
    let mut layout = children(&[
        ("btn_tab_quests", "button", [0, 0, 65, 25]),
        ("btn_tab_help", "button", [70, 0, 140, 25]),
        ("btn_close", "button", [350, 0, 390, 25]),
        ("txt_talk", "text", [145, 0, 340, 25]),
        ("quests", "window", [0, 30, 350, 260]),
        ("list", "window", [0, 30, 350, 260]),
    ]);
    for (id, kind, rect) in [
        ("topic", "button", [0, 0, 105, 20]),
        ("tree_help", "tree", [108, 0, 290, 120]),
        ("txt_help", "text", [108, 120, 290, 160]),
        ("txt_back", "text", [0, 130, 100, 160]),
    ] {
        layout.push_str(&node("root.children.children", id, kind, rect));
        if id == "topic" {
            layout.push_str(&node(
                "root.children.children.children",
                "title",
                "text",
                [0, 0, 105, 20],
            ));
        }
    }
    layout
}

fn topics(content: &mut cs_client::front::roles::FrontContent) {
    add_quest_table(
        content,
        "help_topics",
        r#"
[[row]]
id=1
kind='menu'
title='fixture.title'
order=1
[[row]]
id=2
kind='page'
parent=1
title='fixture.warp'
body='fixture.goal'
order=2
[[row]]
id=3
kind='faq'
title='fixture.item'
order=3
[[row]]
id=4
kind='page'
parent=3
title='fixture.title'
body='fixture.goal'
order=4
[[row]]
id=5
kind='page'
parent=3
title='fixture.warp'
body='fixture.greeting'
order=5
"#,
    );
}

#[test]
fn t_hlp_02_journal_reopens_by_cause_and_builds_topic_templates() {
    let layout = journal_layout();
    let source = guide_source(
        &[("helper", &layout)],
        "",
        TABS,
        "bind=[{action='window:helper',keys=['F10']},{action='window_keep:helper',keys=['F9']}]",
    );
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, topics);
    tap(&mut front, &mut clock, KeyCode::F10);
    assert!(visible_control(&front, "helper", "quests"));
    ui_click(&mut front, &mut clock, "helper", "btn_tab_help");
    assert!(visible_control(&front, "helper", "list"));
    assert_eq!(text_control(&front, "helper", "txt_talk"), "Field work");
    let tree = |front: &FrontRuntime| {
        let id = front.ui.windows.named_window("helper").unwrap();
        let tree = &front.ui.windows.window(id).unwrap().tree;
        let list = tree.find(["list"]).unwrap();
        tree.node(list)
            .unwrap()
            .children()
            .iter()
            .filter_map(|id| tree.node(*id))
            .filter(|node| node.control_id.is_empty())
            .map(|node| node.rect)
            .collect::<Vec<_>>()
    };
    let copies = tree(&front);
    assert_eq!(copies.len(), 2);
    assert_eq!(copies.last().unwrap()[1] - copies.first().unwrap()[1], 25);
    assert!(visible_control(&front, "helper", "list/tree_help/2"));
    tap(&mut front, &mut clock, KeyCode::F9);
    assert!(!visible(&front, "helper"));
    tap(&mut front, &mut clock, KeyCode::F9);
    assert!(visible_control(&front, "helper", "list"));
    ui_click(&mut front, &mut clock, "helper", "btn_close");
    assert!(!visible(&front, "helper"));
    tap(&mut front, &mut clock, KeyCode::F10);
    assert!(visible_control(&front, "helper", "quests"));
    assert_eq!(text_control(&front, "helper", "txt_talk"), "Field work");
    assert!(tree(&front).is_empty());
    ui_click(&mut front, &mut clock, "helper", "btn_tab_help");
    tap(&mut front, &mut clock, KeyCode::Escape);
    tap(&mut front, &mut clock, KeyCode::F10);
    assert!(visible_control(&front, "helper", "quests"));
    assert_ne!(text_control(&front, "helper", "txt_talk"), "Field work");
}

#[test]
fn hlp_013_options_page_closes_by_cause_as_on_close_or_its_toggle_entry() {
    // The journal's options tab hosts a settings root: close and Escape follow `on_close` (apply);
    // `toggle` and `toggle_keep` follow `on_close_by.toggle` (discard).
    let mut layout = journal_layout();
    layout.push_str(&node(
        "root.children",
        "btn_tab_options",
        "button",
        [145, 260, 200, 285],
    ));
    layout.push_str(&node("root.children", "options", "window", [0, 30, 350, 260]));
    layout.push_str(&node(
        "root.children.children",
        "music",
        "button",
        [10, 10, 60, 30],
    ));
    layout.push_str("mode='toggle'\n");
    let tabs = TABS.replace(
        "{tab='help',groups=['list'],talk=[{nation=1,text='fixture.title',portrait=0}]},",
        "{tab='help',groups=['list'],talk=[{nation=1,text='fixture.title',portrait=0}]},\n    {tab='options',groups=['options'],talk=[]},",
    );
    let source = guide_source(
        &[("helper", &layout)],
        "",
        &tabs,
        "bind=[{action='window:helper',keys=['F10']},{action='window_keep:helper',keys=['F9']}]",
    )
    .with(
        cs_profile::engine::settings::FILE,
        "[[window]]\nname='helper'\nroot='options'\non_close='apply'\non_close_by={toggle='discard'}\n\
         controls=[{control='music',setting='audio.music',kind='toggle'}]\n",
    );
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, topics);
    let music = |front: &FrontRuntime| front.current_setting("audio.music").cloned();
    let before = music(&front);
    assert!(before.is_some());
    let edit = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        tap(front, clock, KeyCode::F10);
        assert!(visible(front, "helper"));
        ui_click_dynamic(front, clock, "helper", "btn_tab_options");
        assert!(visible_control(front, "helper", "options/music"));
        ui_click_dynamic(front, clock, "helper", "options/music");
    };
    // `toggle` discards the draft.
    edit(&mut front, &mut clock);
    tap(&mut front, &mut clock, KeyCode::F10);
    clock.run(&mut front);
    assert!(!visible(&front, "helper"));
    assert_eq!(music(&front), before);
    // `toggle_keep` is `toggle` too.
    edit(&mut front, &mut clock);
    tap(&mut front, &mut clock, KeyCode::F9);
    clock.run(&mut front);
    assert!(!visible(&front, "helper"));
    assert_eq!(music(&front), before);
    // `close` applies.
    edit(&mut front, &mut clock);
    ui_click_dynamic(&mut front, &mut clock, "helper", "btn_close");
    clock.run(&mut front);
    assert!(!visible(&front, "helper"));
    let changed = music(&front);
    assert_ne!(changed, before);
    // Escape applies.
    edit(&mut front, &mut clock);
    tap(&mut front, &mut clock, KeyCode::Escape);
    clock.run(&mut front);
    assert!(!visible(&front, "helper"));
    assert_eq!(music(&front), before);
}

/// The five journal tabs of NQP-048, in `nqp.helper.tabs` order, and the group each one shows.
const FIVE_TABS: [(&str, &str); 5] = [
    ("quests", "quests"),
    ("guide", "guide"),
    ("help", "list"),
    ("story", "story"),
    ("options", "options"),
];

/// #179: `journal_layout` with all five tab buttons (push buttons, or toggles as another look draws them) and their
/// groups.
fn five_tab_layout(toggles: bool) -> String {
    let mut layout = journal_layout();
    for (id, rect) in [
        ("btn_tab_guide", [0, 265, 60, 290]),
        ("btn_tab_story", [65, 265, 125, 290]),
        ("btn_tab_options", [130, 265, 190, 290]),
    ] {
        layout.push_str(&node("root.children", id, "button", rect));
    }
    for group in ["guide", "story", "options"] {
        layout.push_str(&node("root.children", group, "window", [0, 30, 350, 260]));
    }
    if toggles {
        for (tab, _) in FIVE_TABS {
            let head = format!("id=\"btn_tab_{tab}\"\nkind=\"button\"\n");
            assert!(layout.contains(&head), "{tab}");
            layout = layout.replace(&head, &format!("{head}mode='toggle'\n"));
        }
    }
    layout
}

/// #179: the tab buttons drawn down (pressed or checked), in tab order.
fn lit_tabs(front: &FrontRuntime) -> Vec<&'static str> {
    FIVE_TABS
        .iter()
        .map(|&(tab, _)| tab)
        .filter(|tab| {
            let node = kind_node(front, "helper", &format!("btn_tab_{tab}"));
            node.button_visual == cs_ui::tree::ButtonVisual::Pressed
                || matches!(&node.control, cs_ui::controls::ControlState::Button(button)
                    if button.checked() || button.pressed())
        })
        .collect()
}

/// #179: the cursor crosses every tab button and leaves the window, so each button's own pass redraws it.
fn sweep_tabs(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    for (tab, _) in FIVE_TABS {
        let [x, y] = point(front, "helper", &format!("btn_tab_{tab}"), [0.5, 0.5]);
        front.queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
        clock.run(front);
    }
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 2.0, y: 2.0 }));
    clock.run(front);
}

/// HLP-012, NQP-048 (#179): exactly one tab is down, the shown page's, from the moment the journal shows (its first
/// page included), after each tab press and after closing and reopening, with push buttons and with toggles alike.
/// The options tab hosts a settings root that checks it (SET-050 `tab`), as a converted package's does.
#[test]
fn t_hlp_02_179_exactly_the_shown_tabs_button_is_down() {
    let tabs = TABS
        .replace(
            "    {tab='help',",
            "    {tab='guide',groups=['guide'],talk=[]},\n    {tab='help',",
        )
        .replace(
            "talk=[{nation=1,text='fixture.title',portrait=0}]},",
            "talk=[{nation=1,text='fixture.title',portrait=0}]},\n    {tab='story',groups=['story'],talk=[]},\n    {tab='options',groups=['options'],talk=[]},",
        );
    assert_eq!(tabs.matches("{tab=").count(), 5);
    for toggles in [false, true] {
        let layout = five_tab_layout(toggles);
        let source = guide_source(
            &[("helper", &layout)],
            "",
            &tabs,
            "bind=[{action='window:helper',keys=['F10']},{action='window_keep:helper',keys=['F9']}]",
        )
        .with(
            cs_profile::engine::settings::FILE,
            "[[window]]\nname='helper'\nroot='options'\ntab='btn_tab_options'\n\
             hide=['quests','guide','list','story']\non_close='discard'\n",
        );
        let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, topics);
        tap(&mut front, &mut clock, KeyCode::F10);
        assert!(visible(&front, "helper"));
        sweep_tabs(&mut front, &mut clock);
        assert_eq!(lit_tabs(&front), ["quests"], "toggles {toggles}: on opening");
        for (tab, group) in FIVE_TABS[1..].iter().chain(&FIVE_TABS[..1]) {
            ui_click_dynamic(&mut front, &mut clock, "helper", &format!("btn_tab_{tab}"));
            assert!(
                visible_control(&front, "helper", group),
                "toggles {toggles}: {tab}"
            );
            assert_eq!(lit_tabs(&front), [*tab], "toggles {toggles}: {tab} pressed");
            sweep_tabs(&mut front, &mut clock);
            assert_eq!(lit_tabs(&front), [*tab], "toggles {toggles}: after {tab}");
        }
        // `close` reopens on the first tab (`first_keep_talk`) ...
        ui_click_dynamic(&mut front, &mut clock, "helper", "btn_tab_story");
        ui_click_dynamic(&mut front, &mut clock, "helper", "btn_close");
        assert!(!visible(&front, "helper"));
        tap(&mut front, &mut clock, KeyCode::F10);
        assert!(visible_control(&front, "helper", "quests"));
        sweep_tabs(&mut front, &mut clock);
        assert_eq!(lit_tabs(&front), ["quests"], "toggles {toggles}: reopened");
        // ... and `toggle_keep` on the tab it was on.
        ui_click_dynamic(&mut front, &mut clock, "helper", "btn_tab_help");
        tap(&mut front, &mut clock, KeyCode::F9);
        assert!(!visible(&front, "helper"));
        tap(&mut front, &mut clock, KeyCode::F9);
        assert!(visible_control(&front, "helper", "list"));
        sweep_tabs(&mut front, &mut clock);
        assert_eq!(lit_tabs(&front), ["help"], "toggles {toggles}: kept");
    }
}

#[test]
fn t_hlp_03_subbar_window_buttons_toggle_like_their_keys() {
    let task = children(&[
        ("btn_map", "button", [0, 45, 65, 65]),
        ("btn_commands", "button", [70, 45, 130, 65]),
        ("btn_open", "button", [140, 45, 205, 65]),
        ("btn_keep", "button", [210, 45, 275, 65]),
        ("btn_world", "button", [280, 45, 345, 65]),
    ]);
    let minimap = children(&[("Img_MiniMap", "image", [0, 0, 160, 130])]);
    let commands = children(&[("btn_close", "button", [5, 5, 35, 25])]);
    let profile = format!(
        "{MAP_PROFILE}
[hlp.subbar]
buttons=[
    {{control='btn_world',action='window_open',arg='world_map'}},
    {{control='btn_map',action='window',arg='minimap'}},
    {{control='btn_commands',action='window',arg='command_list'}},
    {{control='btn_open',action='window_open',arg='command_list'}},
    {{control='btn_keep',action='window_keep',arg='command_list'}},
]
"
    );
    let mut source = guide_source(
        &[
            ("task_bar_sub", &task),
            ("minimap", &minimap),
            ("command_list", &commands),
            ("world_map", MAP),
        ],
        &profile,
        "",
        "bind=[{action='window:task_bar_sub',keys=['F10']},{action='hud.minimap',keys=['F9']},{action='window:command_list',keys=['F8']}]",
    )
    .with(cs_profile::MANIFEST_ID, "name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','ui']")
    .with("profile/ui.toml", "hide_all.restore = []");
    use cs_profile::ProfileSource;
    let path = cs_formats::layout::registry::ASSET_ID;
    let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut registry: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    registry
        .get_mut("task_bar_sub")
        .unwrap()
        .as_table_mut()
        .unwrap()
        .insert(
            "styles".into(),
            toml::Value::Array(vec!["always_on_top".into(), "hide_on_move".into()]),
        );
    source.insert(path, toml::to_string(&registry).unwrap());
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, map_with_minimap);
    let zone = crate::linked_zone("fixture");
    front.update_hud_zone(14, &zone, [0.0; 3]);
    for (name, key) in [("minimap", KeyCode::F9), ("command_list", KeyCode::F8)] {
        tap(&mut front, &mut clock, key);
        assert!(visible(&front, name), "{name} via keyboard");
        tap(&mut front, &mut clock, key);
        assert!(!visible(&front, name), "{name} via keyboard");
    }
    tap(&mut front, &mut clock, KeyCode::F10);
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_world");
    assert!(visible(&front, "world_map"));
    assert!(!visible(&front, "task_bar_sub"));
    ui_click(&mut front, &mut clock, "world_map", "btn_close");
    assert!(!visible(&front, "task_bar_sub"));
    tap(&mut front, &mut clock, KeyCode::F10);
    for (button, name, closes) in [
        ("btn_map", "minimap", true),
        ("btn_commands", "command_list", true),
        ("btn_open", "command_list", false),
        ("btn_keep", "command_list", true),
    ] {
        if button == "btn_keep" {
            tap(&mut front, &mut clock, KeyCode::F8);
        }
        ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", button);
        assert!(visible(&front, name), "{name} via {button}");
        assert!(visible(&front, "task_bar_sub"));
        ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", button);
        assert_eq!(visible(&front, name), !closes, "second click on {button}");
    }
}

#[test]
fn t_iwn_05_status_displays_and_spends_only_the_configured_pool() {
    use cs_client::session::messages::{ClientMessage, StatValue};
    let status = children(&[("tab", "button", [5, 5, 50, 26])]);
    let page = children(&[
        ("pool", "text", [60, 5, 110, 25]),
        ("raise", "button", [60, 30, 110, 52]),
    ]);
    let source = guide_source(
        &[("status", &status), ("status_page", &page)],
        "",
        "",
        "bind=[{action='window:status',keys=['F10']}]",
    )
    .with(cs_profile::MANIFEST_ID, "name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','items']")
    .with("profile/items.toml", "[stats]\npoints_stat='training_credit'")
    .with("profile/ui/items.toml", "
[iwn.status]
tabs=[{control='tab',window='status_page'}]
lines=[{control='pool',text='items.pool'}]
raise=[{control='raise',stat='power'}]
")
    .with("strings/en/items.toml", "
\"items.pool\" = \"{stat.training_credit.base}\"
\"items.cannot_equip\" = \"Cannot equip\"
\"items.destroy_confirm\" = \"Destroy?\"
\"items.count.quantity\" = \"Quantity\"
");
    let stats = |pool, power| ServerMessage::SelfStats {
        hp: 25,
        hp_max: 100,
        mp: 10,
        mp_max: 40,
        experience: 0,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
        stats: [(1, power), (2, pool), (3, 13), (4, 7)]
            .map(|(id, value)| StatValue { id, value })
            .to_vec(),
    };
    let trigger = ClientMessage::GmCommand {
        line: "fixture points".into(),
    };
    let spend = ClientMessage::SpendStatPoint {
        seq: 0,
        stat: 1,
        points: 1,
    };
    let script = WorldScript::new(OWN)
        .at(0, stats(0, 10))
        .on_send(trigger.clone(), [(1, stats(1, 10))])
        .on_send(spend.clone(), [(1, stats(0, 11))]);
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "stats",
            "
[[row]]
id=1
key='power'
[[row]]
id=2
key='training_credit'
bonus=4
[[row]]
id=3
key='free_stat_points'
[[row]]
id=4
key='other_credit'
",
        );
    });
    let pool = |front: &FrontRuntime| {
        kind_node(front, "status_page", "pool")
            .text
            .as_deref()
            .unwrap_or("")
            .to_owned()
    };
    tap(&mut front, &mut clock, KeyCode::F10);
    assert_eq!(pool(&front), "0");
    assert!(!visible_control(&front, "status_page", "raise"));
    front.send_world(trigger).unwrap();
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert_eq!(pool(&front), "1");
    assert!(visible_control(&front, "status_page", "raise"));
    ui_click_dynamic(&mut front, &mut clock, "status_page", "raise");
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert_eq!(pool(&front), "0");
    assert!(!visible_control(&front, "status_page", "raise"));
    assert!(
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == spend.clone().into())
    );
}

#[test]
fn t_hlp_03_taskbar_readiness_collapse_off_zone_and_room_close() {
    let task = children(&[
        ("btn_locked", "button", [0, 45, 65, 65]),
        ("btn_ready", "button", [70, 45, 130, 65]),
        ("base_head", "window", [0, 0, 350, 30]),
        ("btn_inert", "button", [140, 45, 205, 65]),
    ]);
    let layout = journal_layout();
    let profile = r#"
[hlp.subbar]
collapse={hide=['base_head'],shift=['btn_locked','btn_ready'],measure='base_head'}
buttons=[
    {control='btn_locked',action='none',show_when='helper_locked'},
    {control='btn_ready',action='window_open',arg='helper',show_when=['helper_ready','nation:1']},
    {control='btn_inert',action='print',arg='fixture.warp',off_zones=[14]},
]
"#;
    let journal = format!("{TABS}\nrequires={{quest=1,status='active'}}");
    let source = guide_source(
        &[("task_bar_sub", &task), ("helper", &layout)],
        profile,
        &journal,
        "bind=[{action='window:task_bar_sub',keys=['F10']},{action='window:helper',keys=['F9']}]",
    );
    let record = QuestRecord {
        quest: 1,
        status: QuestStatus::Active,
        step: 1,
        variant: 0,
        counters: vec![],
        completions: 0,
        completed_at: None,
    };
    let script = WorldScript::new(OWN)
        .at(
            55,
            ServerMessage::QuestUpdate {
                record,
                reason: QuestUpdateReason::Start,
                deleted: false,
            },
        )
        .at(
            135,
            ServerMessage::RoomState {
                room: 1,
                name: "Study".into(),
                owner: "Test Player".into(),
                owner_id: OWN,
                limit: 4,
                locked: false,
                members: vec!["Test Player".into()],
            },
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, topics);
    tap(&mut front, &mut clock, KeyCode::F9);
    assert!(!visible(&front, "helper"));
    tap(&mut front, &mut clock, KeyCode::F10);
    let bar = front.ui.windows.named_window("task_bar_sub").unwrap();
    let collapsed = front.ui.windows.window(bar).unwrap().rect();
    assert!(visible_control(&front, "task_bar_sub", "btn_locked"));
    assert!(!visible_control(&front, "task_bar_sub", "base_head"));
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_inert");
    assert!(
        !front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|row| row.text == "Practice field")
    );
    for _ in 0..38 {
        clock.run(&mut front);
    }
    assert!(visible_control(&front, "task_bar_sub", "btn_ready"));
    let expanded = front.ui.windows.window(bar).unwrap().rect();
    assert_eq!((collapsed[1] - expanded[1], collapsed[3] - expanded[3]), (30, 0));
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_ready");
    assert!(visible(&front, "helper"));
    front.ui.windows.focus(bar);
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_ready");
    assert!(visible(&front, "helper"));
    assert!(visible(&front, "task_bar_sub"));
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(!visible(&front, "task_bar_sub"));
    tap(&mut front, &mut clock, KeyCode::F10);
    for _ in 0..75 {
        clock.run(&mut front);
    }
    assert!(!visible(&front, "task_bar_sub"));
}

fn ui_click_dynamic(front: &mut FrontRuntime, clock: &mut FrameLoop, window: &str, path: &str) {
    let position = point(front, window, path, [0.5, 0.5]);
    pointer(front, clock, position, MouseButton::Left);
}

#[test]
fn t_hlp_04_service_help_pages_and_return_target_use_the_same_npc() {
    use cs_client::session::messages::NpcWindow;
    let mut layout = children(&[("grp_page", "window", [0, 0, 300, 210])]);
    for (id, kind, rect) in [
        ("txt_title", "text", [0, 0, 200, 25]),
        ("area_body", "text", [0, 30, 70, 115]),
        ("btn_list", "button", [0, 125, 60, 150]),
        ("btn_return", "button", [65, 125, 125, 150]),
        ("btn_close", "button", [130, 125, 190, 150]),
    ] {
        layout.push_str(&node("root.children.children", id, kind, rect));
    }
    layout.push_str(&node("root.children", "grp_list", "window", [0, 0, 300, 210]));
    for (id, kind, rect) in [
        ("txt_heading", "text", [0, 0, 120, 20]),
        ("btn_row_0", "button", [0, 25, 65, 45]),
        ("txt_row_0", "text", [75, 25, 165, 45]),
        ("btn_row_1", "button", [0, 50, 65, 70]),
        ("txt_row_1", "text", [75, 50, 165, 70]),
        ("btn_next", "button", [0, 80, 65, 105]),
        ("btn_prev", "button", [75, 80, 135, 105]),
        ("btn_close", "button", [140, 80, 205, 105]),
    ] {
        layout.push_str(&node("root.children.children", id, kind, rect));
    }
    let service = children(&[("btn_conversation", "button", [0, 0, 100, 26])]);
    let source = guide_source(
        &[("help", &layout), ("item_service", &service)],
        "",
        "",
        "bind=[]",
    );
    let script = WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::ServiceOpen {
                npc: crate::OTHER,
                service: 3,
            },
        )
        .at(
            75,
            ServerMessage::NpcWindowClose {
                npc: crate::OTHER,
                window: NpcWindow::Service,
                code: None,
                detail: None,
            },
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
        add_quest_table(content, "item_services", "[[row]]\nid=3\nkey='guide'\nhelp=11");
        add_quest_table(
            content,
            "help_pages",
            "[[row]]\nid=10\ntitle='fixture.title'\nbody='fixture.goal'\n[[row]]\nid=11\ntitle='fixture.warp'\nbody='guide.long'\n[[row]]\nid=12\ntitle='fixture.item'\nbody='fixture.goal'",
        );
    });
    clock.run(&mut front);
    ui_click_dynamic(&mut front, &mut clock, "item_service", "btn_conversation");
    assert!(visible(&front, "help"));
    assert!(!visible(&front, "item_service"));
    let body = text_control(&front, "help", "grp_page/area_body");
    assert!(body.contains('\n'));
    ui_click(&mut front, &mut clock, "help", "grp_page/btn_list");
    assert_eq!(text_control(&front, "help", "grp_list/txt_row_0"), "Field work");
    for _ in 0..2 {
        ui_click(&mut front, &mut clock, "help", "grp_list/btn_next");
    }
    assert_eq!(
        text_control(&front, "help", "grp_list/txt_row_0"),
        "Practice field"
    );
    ui_click(&mut front, &mut clock, "help", "grp_list/btn_row_1");
    ui_click(&mut front, &mut clock, "help", "grp_page/btn_return");
    assert!(visible(&front, "item_service"));
    assert!(visible(&front, "help"));
    assert!(
        !recording
            .messages()
            .iter()
            .any(|entry| matches!(entry.message, ClientMessage::NpcWindowClose { .. }))
    );
    ui_click_dynamic(&mut front, &mut clock, "item_service", "btn_conversation");
    ui_click(&mut front, &mut clock, "help", "grp_page/btn_close");
    assert_eq!(
        recording
            .messages()
            .iter()
            .filter(|entry| matches!(
                entry.message,
                ClientMessage::NpcWindowClose {
                    npc: crate::OTHER,
                    window: NpcWindow::Service,
                    ..
                }
            ))
            .count(),
        1
    );
}

const COMMANDS: &str = r#"
[hud.cmd]
categories=[{text='fixture.goal',tooltip='fixture.item'},{text='fixture.warp'}]
list=[
    {word='fixture.item',action='print',arg='fixture.title',listed=true,category=0,prompt='never'},
    {word='fixture.warp',action='print',arg='fixture.goal',listed=true,category=0,prompt='always'},
    {word='fixture.title',action='print',arg='fixture.item',listed=true,category=1,prompt='unless_player_target'},
    {word='fixture.goal',action='none',listed=false,category=0},
]
"#;

fn command_source(commands: &str, profile: &str) -> cs_profile::MemorySource {
    let list = children(&[
        ("list_categories", "list", [0, 0, 140, 135]),
        ("list_commands", "list", [145, 0, 285, 135]),
        ("btn_close", "button", [350, 4, 390, 28]),
    ]);
    let prompt = children(&[
        ("txt_command", "text", [0, 0, 190, 25]),
        ("edit_arg", "entry", [0, 30, 190, 55]),
        ("btn_ok", "button", [0, 60, 80, 85]),
        ("btn_cancel", "button", [90, 60, 170, 85]),
    ]);
    let mut source = guide_source(
        &[("command_list", &list), ("command_prompt", &prompt)],
        profile,
        "",
        "bind=[{action='window:command_list',keys=['F10']}]",
    );
    use cs_profile::ProfileSource;
    let path = cs_profile::engine::hud::FILE;
    let existing = source.read(path, cs_profile::MAX_FILE_BYTES);
    let mut doc = existing
        .ok()
        .and_then(|bytes| std::str::from_utf8(&bytes).ok()?.parse::<toml::Table>().ok())
        .unwrap_or_default();
    let configured: toml::Table = commands.parse().unwrap();
    for (key, value) in configured.get("hud").unwrap().as_table().unwrap() {
        doc.insert(key.clone(), value.clone());
    }
    source.insert(path, toml::to_string(&doc).unwrap());
    source
}

// T-UIS-07 (UIS-023, Q-2484), HLP-043: the argument prompt is the command list's attached popup: clicks on the list
// leave it in front with focus and run nothing, typed text goes into `edit_arg` and no key binding runs, its Cancel
// closes it and leaves the list, whose close button works afterwards.
#[test]
fn t_uis_07_q2484_the_command_prompt_takes_the_lists_clicks_and_keys() {
    let source = command_source(COMMANDS, "");
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, |_| {});
    tap(&mut front, &mut clock, KeyCode::F10);
    tap(&mut front, &mut clock, KeyCode::Tab);
    tap(&mut front, &mut clock, KeyCode::ArrowDown);
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert!(visible(&front, "command_prompt"));
    // The fixture's prompt has the list's place on the screen.
    crate::child_dialogs::uncover_owner(&mut front, "command_prompt", "command_list");
    let lines = front.hud().unwrap().lines().len();
    let find = |front: &FrontRuntime, window: &str, name: &str| {
        let id = front.ui.windows.named_window(window).unwrap();
        front.ui.windows.window(id).unwrap().tree.find([name]).unwrap()
    };
    let child = crate::child_dialogs::ChildDialog {
        dialog: "command_prompt",
        owner: "command_list",
        entry: Some((find(&front, "command_prompt", "edit_arg"), "hi")),
        cancel: find(&front, "command_prompt", "btn_cancel"),
        close: Some(find(&front, "command_list", "btn_close")),
    };
    crate::child_dialogs::check(&mut front, &mut clock, &child);
    assert_eq!(front.hud().unwrap().lines().len(), lines, "no command ran");
}

#[test]
fn t_hlp_05_command_categories_filter_prompt_and_keep_selection() {
    let source = command_source(COMMANDS, "");
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, |_| {});
    tap(&mut front, &mut clock, KeyCode::F10);
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|row| row.text == "Field work")
    );
    tap(&mut front, &mut clock, KeyCode::Tab);
    tap(&mut front, &mut clock, KeyCode::ArrowDown);
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert!(visible(&front, "command_prompt"));
    assert_eq!(
        text_control(&front, "command_prompt", "txt_command"),
        "/Practice field"
    );
    let line_count = front.hud().unwrap().lines().len();
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert_eq!(front.hud().unwrap().lines().len(), line_count);
    front.queue_input(InputEvent::Text(TextEvent::Chars("sample".into())));
    clock.run(&mut front);
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert!(visible(&front, "command_prompt"));
    assert_eq!(text_control(&front, "command_prompt", "edit_arg"), "");
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|row| row.text == "Bring supplies")
    );
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(!visible(&front, "command_prompt"));
    tap(&mut front, &mut clock, KeyCode::Tab);
    tap(&mut front, &mut clock, KeyCode::ArrowDown);
    tap(&mut front, &mut clock, KeyCode::F10);
    tap(&mut front, &mut clock, KeyCode::F10);
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert_eq!(
        text_control(&front, "command_prompt", "txt_command"),
        "/Field work"
    );
}

#[test]
fn t_hlp_06_notice_replaces_event_tip_and_respects_slide_duration() {
    let layout = children(&[
        ("txt_notice", "text", [0, 0, 80, 40]),
        ("txt_event_heading", "text", [0, 60, 160, 82]),
        ("txt_event", "text", [0, 84, 170, 108]),
        ("txt_tip", "text", [0, 84, 170, 108]),
        ("btn_close", "button", [250, 2, 320, 25]),
    ]);
    let mut source = guide_source(&[("notice", &layout)], "[hud.notice]\nline_gap=5", "", "bind=[]");
    use cs_profile::ProfileSource;
    let path = cs_profile::engine::hud::FILE;
    let mut hud: toml::Table = std::str::from_utf8(&source.read(path, cs_profile::MAX_FILE_BYTES).unwrap())
        .unwrap()
        .parse()
        .unwrap();
    hud.insert(
        "notice".into(),
        toml::Value::Table("tips=['guide.notice_tip']".parse().unwrap()),
    );
    source.insert(path, toml::to_string(&hud).unwrap());
    let registry = cs_formats::layout::registry::ASSET_ID;
    let mut doc: toml::Table =
        std::str::from_utf8(&source.read(registry, cs_profile::MAX_FILE_BYTES).unwrap())
            .unwrap()
            .parse()
            .unwrap();
    let notice = doc.get_mut("notice").unwrap().as_table_mut().unwrap();
    notice.insert(
        "slide".into(),
        toml::Value::Table(
            "from='right'\nspeed=500.0\nspeed_out=1600.0\nmin_step=0.0"
                .parse()
                .unwrap(),
        ),
    );
    source.insert(registry, toml::to_string(&doc).unwrap());
    let script = WorldScript::new(OWN)
        .at(
            0,
            ServerMessage::NoticeLines {
                lines: vec!["  Alpha beta gamma delta|next".into(), "#Practice".into()],
            },
        )
        .at(
            55,
            ServerMessage::NoticeLines {
                lines: vec!["Second notice".into()],
            },
        )
        .at(85, ServerMessage::NoticeLines { lines: vec![] });
    let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
    clock.run(&mut front);
    assert_eq!(text_control(&front, "notice", "txt_event"), " Practice");
    let notice_id = front.ui.windows.named_window("notice").unwrap();
    assert!(!front.ui.windows.window(notice_id).unwrap().allows_hover());
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(visible(&front, "notice"));
    for _ in 0..34 {
        clock.run(&mut front);
    }
    assert_eq!(text_control(&front, "notice", "txt_tip"), "Read the guide");
    assert!(!visible_control(&front, "notice", "txt_event"));
    for _ in 0..25 {
        clock.run(&mut front);
    }
    assert!(!visible(&front, "notice"));
}

#[test]
fn t_hud_017_low_hp_tip_arms_when_muted_and_rearms_above_threshold() {
    use cs_client::session::messages::{ChatChannel, ClientMessage};
    let popup = children(&[("txt_talk", "text", [0, 0, 260, 40])]);
    let source = guide_source(&[("quest_popup", &popup)], "", "", "bind=[]");
    let steps = [
        (100, 400, false), // A low percentage without a loss.
        (100, 350, false), // Lowering the maximum alone raises nothing.
        (25, 100, false),  // Arms while muted.
        (24, 100, false),
        (24, 90, false),  // A change to maximum HP only.
        (30, 100, false), // Exactly the threshold does not disarm.
        (23, 100, false),
        (31, 100, false), // Above the threshold disarms.
        (30, 100, false), // Exactly the threshold does not raise.
        (29, 100, true),
        (28, 100, false),
    ];
    let request = |index: usize| ClientMessage::ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: format!("Vitals {index}"),
    };
    let mut script = WorldScript::new(OWN);
    for (index, (hp, hp_max, _)) in steps.into_iter().enumerate() {
        script = script.on_send(
            request(index),
            [(
                0,
                ServerMessage::SelfStats {
                    hp,
                    hp_max,
                    mp: 50,
                    mp_max: 50,
                    experience: 0,
                    hp_source: None,
                    attack_interval: None,
                    attack_reach: None,
                    attack_centre_limit: None,
                    stats: vec![],
                },
            )],
        );
    }
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "[[row]]
id=1
event='hp_low'
speaker='popup'
text='fixture.item'
time=0.3
priority=1",
        );
    });
    for (index, (_, _, show)) in steps.into_iter().enumerate() {
        if index == 2 || index == 3 {
            front
                .settings_store()
                .commit("helper.mute_messages", toml::Value::Boolean(index == 2))
                .unwrap();
            clock.run(&mut front);
        }
        front.send_world(request(index)).unwrap();
        for _ in 0..3 {
            clock.run(&mut front);
        }
        assert_eq!(visible(&front, "quest_popup"), show, "vitals step {index}");
        if show {
            assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Supplies");
            crate::run_until(&mut front, &mut clock, |front| !visible(front, "quest_popup"));
        }
    }
}

#[test]
fn t_hlp_09_town_checks_refusals_and_recommends_a_player() {
    let task = children(&[
        ("btn_town", "button", [0, 40, 90, 65]),
        ("btn_recommend", "button", [95, 40, 190, 65]),
    ]);
    let source = guide_source(
        &[("task_bar_sub", &task)],
        r#"
[hlp.subbar]
buttons=[{control='btn_town',action='server',arg='town'},{control='btn_recommend',action='server',arg='recommend'}]
[hlp.town]
min_hp_percent=50
"#,
        "",
        "bind=[{action='target_nearest_party',keys=['KeyX']}]",
    );
    let town = M10::TownReturn { seq: 1 };
    let low = |hp| ServerMessage::SelfStats {
        hp,
        hp_max: 100,
        mp: 50,
        mp_max: 50,
        experience: 0,
        hp_source: None,
        attack_interval: None,
        attack_reach: None,
        attack_centre_limit: None,
        stats: vec![],
    };
    let script = WorldScript::new(OWN)
        .at(12, low(49))
        .at(85, low(50))
        .at(
            0,
            crate::entity_spawn(
                crate::OTHER,
                cs_client::session::messages::EntityKind::Player,
                [2.0, 0.0, 2.0],
            ),
        )
        .on_send(
            town.clone(),
            [(
                0,
                ServerMessage::TownResult {
                    seq: 1,
                    code: TownCode::Cooldown,
                },
            )],
        );
    let (mut front, mut clock, recording) = movement_session_from(script, &source, |_| {});
    show(&mut front, &mut clock, "task_bar_sub");
    for _ in 0..12 {
        clock.run(&mut front);
    }
    assert_eq!(front.world_player().unwrap().character.hp, 49);
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_town");
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_recommend");
    assert!(
        !recording
            .requests()
            .iter()
            .any(|entry| matches!(entry.request, WorldRequest::M10(_)))
    );
    for _ in 0..52 {
        clock.run(&mut front);
    }
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_town");
    clock.run(&mut front);
    assert!(
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == WorldRequest::M10(town.clone()))
    );
    assert!(
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|row| row.text == "Wait before returning"),
        "requests={:?}, lines={:?}",
        recording.requests(),
        front.hud().unwrap().lines()
    );
    front
        .ui
        .windows
        .hide(front.ui.windows.named_window("task_bar_sub").unwrap());
    front.set_world_party(vec![crate::OTHER]);
    let mut picks = crate::PickFixture::default();
    crate::press_target(&mut front, &mut clock, &mut picks, KeyCode::KeyX);
    assert_eq!(
        front.world_target(),
        Some(cs_client::world::pick::Selection::Entity(crate::OTHER))
    );
    show(&mut front, &mut clock, "task_bar_sub");
    ui_click_dynamic(&mut front, &mut clock, "task_bar_sub", "btn_recommend");
    assert!(
        recording
            .requests()
            .iter()
            .any(|entry| entry.request == WorldRequest::M10(M10::Recommend { target: crate::OTHER }))
    );
}

// T-MSG-63 (client half): `MoneyBonus` changes neither the receiver's balance nor the money the inventory shows; it
// only prints, plays its effect and raises its helper event (HLP-092, HLP-093).
#[test]
fn t_hlp_10_t_msg_63_money_bonus_preserves_balance_and_plays_configured_effect() {
    let profile = r#"
[hlp.money_bonus]
colour=4281234567
effects=[{times=3,effect=900}]
[hlp.events]
money_bonus=[{times=3,event='money_bonus',key=4}]
experience_bonus=[{times=4,event='experience_bonus',key=6}]
"#;
    let popup = children(&[("txt_talk", "text", [8, 5, 320, 35])]);
    let inventory = children(&[("text_gold", "text", [8, 5, 160, 25])]);
    let source = guide_source(
        &[("quest_popup", &popup), ("inventory", &inventory)],
        profile,
        "",
        "bind=[]",
    );
    let script = WorldScript::new(OWN)
        .at(
            2,
            ServerMessage::Inventory {
                money: 1250,
                weight: 0,
                capacity: 100,
                areas: vec![],
                slots: vec![],
            },
        )
        .at(30, ServerMessage::MoneyBonus { id: OWN, times: 3 })
        .at(63, ServerMessage::ExperienceBonus { id: OWN, times: 4 });
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        add_quest_table(
            content,
            "helper_messages",
            "[[row]]\nid=1\nevent='money_bonus'\nkey=4\nspeaker='popup'\ntext='fixture.title'\ntime=1.0\npriority=1\n[[row]]\nid=2\nevent='experience_bonus'\nkey=6\nspeaker='popup'\ntext='fixture.warp'\ntime=1.0\npriority=1",
        );
    });
    let balance = |front: &FrontRuntime| front.hud().unwrap().item_core().copy.money;
    let shown = |front: &FrontRuntime| {
        let id = front.ui.windows.named_window("inventory").unwrap();
        let tree = &front.ui.windows.window(id).unwrap().tree;
        tree.node(tree.find(["text_gold"]).unwrap()).unwrap().text.clone()
    };
    let bonus_line = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|row| row.text == "Coin multiplier 3" && row.colour == 4281234567)
    };
    crate::run_until(&mut front, &mut clock, |front| balance(front) == 1250);
    show(&mut front, &mut clock, "inventory");
    // Before `MoneyBonus`: the balance and the money the inventory shows.
    assert!(!bonus_line(&front));
    assert_eq!(balance(&front), 1250);
    assert_eq!(shown(&front).as_deref(), Some("1,250"));
    crate::run_until(&mut front, &mut clock, bonus_line);
    clock.run(&mut front);
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Field work");
    // After it: both unchanged.
    assert_eq!(balance(&front), 1250);
    assert_eq!(shown(&front).as_deref(), Some("1,250"));
    assert!(
        front
            .take_hud_events()
            .iter()
            .any(|event| matches!(event, cs_client::hud::Event::Effect(request) if request.effect_id == 900))
    );
    crate::run_until(&mut front, &mut clock, |front| {
        text_control(front, "quest_popup", "txt_talk") == "Practice field"
    });
}

fn view_layout() -> String {
    let mut layout = journal_layout();
    layout.push_str(&children(&[("page", "window", [110, 30, 360, 230])]));
    for (id, kind, rect) in [
        ("lines", "tree", [0, 0, 200, 80]),
        ("line", "text", [0, 0, 105, 16]),
        ("picture", "image", [0, 0, 19, 20]),
        ("back", "button", [0, 95, 90, 115]),
    ] {
        layout.push_str(&node("root.children.children", id, kind, rect));
    }
    layout.push_str(&children(&[("faq", "window", [0, 30, 360, 230])]));
    for (id, kind, rect) in [
        ("edit_find", "entry", [0, 0, 180, 24]),
        ("find", "button", [190, 0, 260, 24]),
        ("title", "text", [0, 24, 190, 45]),
        ("results", "window", [0, 46, 200, 135]),
    ] {
        layout.push_str(&node("root.children.children", id, kind, rect));
    }
    for (id, kind, rect) in [
        ("tree", "tree", [0, 0, 200, 80]),
        ("line", "text", [0, 0, 160, 18]),
    ] {
        layout.push_str(&node("root.children.children.children", id, kind, rect));
    }
    layout.push_str(&children(&[("answer", "window", [0, 30, 355, 230])]));
    for (id, kind, rect) in [
        ("text", "text", [0, 0, 200, 100]),
        ("back", "button", [0, 105, 90, 130]),
    ] {
        layout.push_str(&node("root.children.children", id, kind, rect));
    }
    layout
}

const VIEWS: &str = r#"
page_view=[
    {from='help',group='page',replaces=['list'],tree='page/lines',line='page/line',picture='page/picture',back='page/back',title_colour=4278255360,min_pitch=22,line_gap=4},
    {from='faq',group='answer',replaces=['faq/results'],text='answer/text',back='answer/back',title_colour=4278255360},
]
faq_view={group='faq',replaces=['list'],title='faq/title',find='faq/find',results='faq/results',tree='faq/results/tree',line='faq/results/line',min_pitch=20,line_gap=5}
"#;

fn with_views() -> cs_profile::MemorySource {
    let layout = view_layout();
    guide_source(
        &[("helper", &layout)],
        "",
        &format!("{TABS}{VIEWS}"),
        "bind=[{action='window:helper',keys=['F10']}]",
    )
}

fn start_help(front: &mut FrontRuntime, clock: &mut FrameLoop) {
    tap(front, clock, KeyCode::F10);
    ui_click(front, clock, "helper", "btn_tab_help");
}

#[test]
fn t_hlp_11_page_view_renders_lines_and_pictures_and_restores_its_list() {
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &with_views(), |content| {
        topics(content);
        add_quest_table(
            content,
            "help_topics",
            "[[row]]\nid=1\nkind='menu'\ntitle='fixture.title'\norder=1\n[[row]]\nid=2\nparent=1\nkind='page'\ntitle='fixture.warp'\nbody='guide.page'\norder=2",
        );
    });
    start_help(&mut front, &mut clock);
    let p = point(&front, "helper", "list/tree_help", [0.15, 0.017]);
    pointer(&mut front, &mut clock, p, MouseButton::Left);
    assert!(
        visible_control(&front, "helper", "page"),
        "body {:?}, tree {:?}",
        kind_node(&front, "helper", "list/txt_help").text,
        kind_node(&front, "helper", "list/tree_help").control
    );
    assert!(!visible_control(&front, "helper", "list"));
    assert!(!visible_control(&front, "helper", "page/line"));
    let mut draw = UiDrawList::default();
    front.draw_ui(&mut draw);
    assert!(!draw.quads.is_empty());
    ui_click_dynamic(&mut front, &mut clock, "helper", "page/back");
    assert!(!visible_control(&front, "helper", "page"));
    assert!(visible_control(&front, "helper", "list/tree_help/2"));
}

#[test]
fn t_hlp_12_faq_view_searches_case_insensitively_and_serves_its_own_page() {
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &with_views(), topics);
    start_help(&mut front, &mut clock);
    let [x, y] = point(&front, "helper", "list/topic", [0.5, 0.5]);
    pointer(&mut front, &mut clock, [x, y + 25.0], MouseButton::Left);
    assert!(visible_control(&front, "helper", "faq"));
    assert!(!visible_control(&front, "helper", "faq/results"));
    tap(&mut front, &mut clock, KeyCode::Enter);
    assert!(visible_control(&front, "helper", "faq/results"));
    front.queue_input(InputEvent::Text(TextEvent::Chars("FIELD WORK".into())));
    clock.run(&mut front);
    tap(&mut front, &mut clock, KeyCode::Enter);
    let p = point(&front, "helper", "faq/results/tree", [0.21, 0.07]);
    pointer(&mut front, &mut clock, p, MouseButton::Left);
    pointer(&mut front, &mut clock, p, MouseButton::Left);
    assert!(visible_control(&front, "helper", "answer"));
    assert!(!visible_control(&front, "helper", "page"));
    assert!(
        kind_node(&front, "helper", "answer/text")
            .text
            .as_deref()
            .unwrap()
            .contains("Bring supplies")
    );
    ui_click_dynamic(&mut front, &mut clock, "helper", "answer/back");
    assert!(visible_control(&front, "helper", "faq/results"));
    ui_click(&mut front, &mut clock, "helper", "btn_tab_quests");
    assert!(!visible_control(&front, "helper", "faq"));
}

#[test]
fn t_hlp_11_t_hlp_12_invalid_view_configurations_fail_profile_load() {
    let schema = cs_profile::engine::profile_schema().unwrap();
    let tables = cs_profile::engine::engine_tables().unwrap();
    for profile in [
        "[nqp.helper]\npage_view=[{text='page/text',tree='page/tree',line='page/line'}]",
        "[nqp.helper]\npage_view=[{from='faq'}]",
        "[nqp.helper]\npage_view=[{},{from='help'}]",
        "[nqp.helper]\nfaq_view={group='faq',tree='faq/tree',line='faq/line'}",
    ] {
        let source = guide_source(&[], "", profile, "bind=[]");
        assert!(
            cs_engine::assets::load_item_profile(&source, &schema, &tables).is_err(),
            "{profile}"
        );
    }
}

#[test]
fn t_hlp_10_warp_list_banner_depends_on_result_order_and_zone_event_wins() {
    let warp = children(&[
        ("list_warps", "list", [5, 5, 170, 65]),
        ("btn_ok", "button", [5, 75, 85, 100]),
    ]);
    let popup = children(&[("txt_talk", "text", [8, 5, 320, 35])]);
    let source = guide_source(&[("warp_list", &warp),("quest_popup",&popup)], r#"
[hlp.events]
zones=[{zones=[15],nations=[1],event='fixture_arrival',clear=true}]
"#, "", "bind=[]")
        .with(cs_profile::MANIFEST_ID,"name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','zone','helper_ui','quests_party_ui']")
        .with("profile/zone.toml","arrival_notice_colour=0xff235ca1");
    let warp_list = ServerMessage::WarpList {
        token: 10,
        source: WarpSource::Object,
        source_id: 1,
        entries: vec![WarpEntry {
            id: 3,
            name: id("fixture.warp"),
            notice: None,
            price: 0,
            zone: 15,
            min_level: 1,
        }],
    };
    let change = ServerMessage::ZoneChange {
        zone: 15,
        position: [0.0; 3],
        heading: 0.0,
    };
    let warp_result = ServerMessage::WarpResult {
        id: 3,
        name: None,
        code: WarpCode::Ok,
        args: vec![],
        detail: None,
    };
    for (use_warp, result_first) in [(false, false), (true, false), (true, true)] {
        let mut script = WorldScript::new(OWN).at(
            4,
            ServerMessage::QuestList {
                part: 0,
                parts: 1,
                records: vec![],
            },
        );
        if use_warp {
            let mut reply = vec![(2, change.clone()), (3, ServerMessage::ZoneEntered { zone: 15 })];
            if result_first {
                reply.insert(0, (1, warp_result.clone()));
            }
            script = script
                .at(65, warp_list.clone())
                .on_send(M10::WarpChoose { token: 10, id: 3 }, reply);
        } else {
            script = script
                .at(65, change.clone())
                .at(70, ServerMessage::ZoneEntered { zone: 15 });
        }
        let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
            add_quest_table(
                content,
                "zones",
                r#"
[[row]]
id=14
name='fixture.title'
label='fixture.title'
zone='zones/a.cszone'
environment='env/a.csenv'
arrival_notice=false
[[row]]
id=15
name='fixture.warp'
label='fixture.warp'
zone='zones/b.cszone'
environment='env/b.csenv'
arrival_warp_list_only=true
"#,
            );
            add_quest_table(
                content,
                "helper_messages",
                r#"
[[row]]
id=1
event='greeting'
speaker='popup'
text='fixture.item'
time=30.0
priority=1
[[row]]
id=2
event='fixture_arrival'
speaker='popup'
text='fixture.goal'
time=10.0
priority=1
[[row]]
id=3
event='zone_enter'
key=15
speaker='popup'
text='fixture.warp'
time=10.0
priority=1
"#,
            );
        });
        if use_warp {
            crate::run_until(&mut front, &mut clock, |front| visible(front, "warp_list"));
            ui_click(&mut front, &mut clock, "warp_list", "btn_ok");
        }
        crate::run_until(&mut front, &mut clock, |front| {
            front.screen() == cs_client::front::Screen::World
                && front.world_player().is_some_and(|player| player.zone == 15)
        });
        for _ in 0..4 {
            clock.run(&mut front);
        }
        assert_eq!(
            text_control(&front, "quest_popup", "txt_talk"),
            "Bring supplies",
            "warp={use_warp}, early result={result_first}, state={:?}",
            front.state()
        );
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        let banner = draw.quads.iter().any(|quad| {
            matches!(quad.texture, UiTexture::GlyphAtlas(_)) && quad.colour & 0x00ff_ffff == 0x00a1_5c23
        });
        assert_eq!(
            banner,
            use_warp && !result_first,
            "warp={use_warp}, early result={result_first}"
        );
    }
}

#[test]
fn t_hlp_08_minimap_notes_use_zoom_and_the_whole_zone_view() {
    let mut minimap = children(&[
        ("Img_MiniMap", "image", [0, 0, 160, 130]),
        ("whole", "image", [160, 0, 340, 130]),
        ("area_notes", "area", [0, 0, 340, 130]),
        ("Btn_ZoomIn", "button", [0, 132, 30, 154]),
        ("Btn_ZoomOut", "button", [33, 132, 63, 154]),
    ]);
    minimap.push_str(&node("root.children", "grp_note_tip", "window", [0, 0, 90, 24]));
    minimap.push_str(&node(
        "root.children.children",
        "txt_note",
        "text",
        [0, 0, 90, 24],
    ));
    let helper = format!("{MAP_PROFILE}\n[hlp.minimap]\nnote_tip_offset=[24, 31]");
    let mut source = guide_source(&[("world_map",MAP),("minimap",&minimap)], &helper, "",
        "bind=[{action='wkc.war_map',keys=['F10']}]")
        .with(cs_profile::MANIFEST_ID,"name='guide-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','wkc']")
        .with("profile/wkc.toml","[[wkc.war_map]]\nwindow='minimap'\nzones=[14]\nfull_view='whole'");
    use cs_profile::ProfileSource;
    let path = cs_profile::engine::hud::FILE;
    let bytes = source.read(path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    hud.insert(
        "minimap".into(),
        toml::Value::Table("zoom=1.0\nzoom_step=2.0".parse().unwrap()),
    );
    source.insert(path, toml::to_string(&hud).unwrap());
    let trigger = cs_client::session::messages::ClientMessage::GmCommand {
        line: "fixture reset".into(),
    };
    let pan = cs_client::session::messages::ClientMessage::GmCommand {
        line: "fixture pan".into(),
    };
    let script = WorldScript::new(OWN)
        .on_send(
            pan.clone(),
            [(
                1,
                ServerMessage::Teleport {
                    position: [80.0, 0.0, 0.0],
                    heading: 0.0,
                },
            )],
        )
        .on_send(
            trigger.clone(),
            [(
                1,
                ServerMessage::ZoneChange {
                    zone: 14,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, map_with_minimap);
    let root = tempfile::tempdir().unwrap();
    finish_character_store(&mut front, root.path());
    show(&mut front, &mut clock, "world_map");
    let placement = point(&front, "world_map", "area_notes", [0.49, 0.45]);
    pointer(&mut front, &mut clock, placement, MouseButton::Left);
    front.queue_input(InputEvent::Text(TextEvent::Chars("Survey".into())));
    clock.run(&mut front);
    ui_click(&mut front, &mut clock, "world_map", "grp_note_edit/btn_save");
    ui_click(&mut front, &mut clock, "world_map", "btn_close");
    let mut zone = crate::linked_zone("fixture");
    zone.header.map_min = [-100.0, -50.0];
    zone.header.map_max = [100.0, 50.0];
    front.update_hud_zone(14, &zone, [0.0; 3]);
    show(&mut front, &mut clock, "minimap");
    assert!(visible_control(&front, "minimap", "whole"));
    assert!(map_marker(&mut front, "tex/pin.ktx2").is_empty());
    tap(&mut front, &mut clock, KeyCode::F10);
    let normal = map_marker(&mut front, "tex/pin.ktx2");
    assert_eq!(normal.len(), 1);
    ui_click_dynamic(&mut front, &mut clock, "minimap", "Btn_ZoomIn");
    let zoomed = map_marker(&mut front, "tex/pin.ktx2");
    assert_eq!(zoomed.len(), 1);
    assert_ne!(normal, zoomed);
    let [l, t, r, b] = zoomed[0];
    front.queue_input(InputEvent::CursorMoved(CursorPosition {
        x: f64::from(l),
        y: f64::from(t + b) * 0.5,
    }));
    clock.run(&mut front);
    assert!(!visible_control(&front, "minimap", "grp_note_tip"));
    let cursor = CursorPosition {
        x: f64::from(l + r) * 0.5,
        y: f64::from(t + b) * 0.5,
    };
    front.queue_input(InputEvent::CursorMoved(cursor));
    clock.run(&mut front);
    assert_eq!(text_control(&front, "minimap", "grp_note_tip/txt_note"), "Survey");
    assert!(visible_control(&front, "minimap", "grp_note_tip"));
    let [tip_x, tip_y, _, _] = kind_node(&front, "minimap", "grp_note_tip").rect;
    assert_eq!(
        [tip_x, tip_y],
        [(l + 24.0).round() as i32, (t + 31.0).round() as i32]
    );
    tap(&mut front, &mut clock, KeyCode::F10);
    assert!(map_marker(&mut front, "tex/pin.ktx2").is_empty());
    assert!(!visible_control(&front, "minimap", "grp_note_tip"));
    tap(&mut front, &mut clock, KeyCode::F10);
    assert_eq!(map_marker(&mut front, "tex/pin.ktx2"), zoomed);
    front.send_world(pan).unwrap();
    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert!(map_marker(&mut front, "tex/pin.ktx2").is_empty());
    assert!(!visible_control(&front, "minimap", "grp_note_tip"));
    front.send_world(trigger).unwrap();
    for _ in 0..3 {
        clock.run(&mut front);
    }
    crate::run_until(&mut front, &mut clock, |front| {
        front.screen() == cs_client::front::Screen::World
            && front.ui.windows.named_window("minimap").is_some()
    });
    front.update_hud_zone(14, &zone, [0.0; 3]);
    show(&mut front, &mut clock, "minimap");
    assert!(visible_control(&front, "minimap", "whole"));
    assert!(map_marker(&mut front, "tex/pin.ktx2").is_empty());
}

#[test]
fn t_hlp_10_item_event_requires_the_inventory_reason_and_rarity() {
    use cs_client::session::messages::{InventoryReason, ItemInst, Pos, SlotChange};
    use cs_formats::table::RowInput;
    let popup = children(&[("txt_talk", "text", [8, 5, 320, 35])]);
    let source = guide_source(
        &[("quest_popup", &popup)],
        r#"
[hlp.events]
items=[{reasons=['pick_up'],rarities=[7],event='fixture_pickup'},{reasons=['pick_up'],rarities=[7],event='ignored'}]
"#,
        "",
        "bind=[]",
    );
    let update = |reason, item| ServerMessage::InventoryUpdate {
        reason,
        money: None,
        weight: None,
        areas: None,
        notice: None,
        changes: vec![SlotChange {
            pos: Pos { area: 1, index: 0 },
            inst: Some(ItemInst {
                serial: 1,
                item,
                count: 1,
                durability: 1,
                state: 0,
                expires: None,
                props: vec![],
            }),
        }],
    };
    let script = WorldScript::new(OWN)
        .at(16, update(InventoryReason::Move, 1000))
        .at(24, update(InventoryReason::PickUp, 2000))
        .at(65, update(InventoryReason::PickUp, 1000));
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        content.tables.insert(
            "items".into(),
            crate::fixture_entity_table(
                "[[column]]\nname='id'\ntype='u32'\nkey=true\n[[column]]\nname='rarity'\ntype='u8'",
                vec![
                    RowInput::new(()).with("id", 1000u32).with("rarity", 7u8),
                    RowInput::new(()).with("id", 2000u32).with("rarity", 1u8),
                ],
            ),
        );
        add_quest_table(
            content,
            "helper_messages",
            "[[row]]\nid=1\nevent='fixture_pickup'\nspeaker='popup'\ntext='fixture.item'\ntime=5.0\npriority=1",
        );
    });
    for _ in 0..16 {
        clock.run(&mut front);
    }
    assert!(!visible(&front, "quest_popup"));
    crate::run_until(&mut front, &mut clock, |front| visible(front, "quest_popup"));
    assert_eq!(text_control(&front, "quest_popup", "txt_talk"), "Supplies");
}

#[test]
fn t_hlp_01_named_controls_resolve_even_when_the_finder_group_is_absent() {
    use cs_profile::ProfileSource;
    let layout = MAP
        .replace("id = 'grp_finder'", "id = 'unused_finder'")
        .replace("id = 'btn_finder'", "id = 'find_places'")
        .replace("id = 'btn_close'", "id = 'close_map'");
    let mut source = guide_source(&[("world_map", &layout)], MAP_PROFILE, "", "bind=[]");
    let path = cs_profile::engine::hud::FILE;
    let mut hud = String::from_utf8(source.read(path, cs_profile::MAX_FILE_BYTES).unwrap()).unwrap();
    hud.push_str("\n[windows.world_map]\nids={btn_finder='find_places',btn_close='close_map'}\n");
    source.insert(path, hud);
    let (mut front, mut clock, _) = movement_session_from(WorldScript::new(OWN), &source, map_tables);
    show(&mut front, &mut clock, "world_map");
    assert!(
        front
            .hud()
            .unwrap()
            .m10_control("world_map", "grp_finder")
            .is_none()
    );
    assert!(
        front
            .hud()
            .unwrap()
            .missing_bindings()
            .any(|(layout, role)| layout == "ui/m10/world_map.cslayout" && role == "grp_finder")
    );
    ui_click(&mut front, &mut clock, "world_map", "btn_page_list");
    ui_click(&mut front, &mut clock, "world_map", "btn_finder");
    assert!(visible_control(&front, "world_map", "grp_page_list"));
    ui_click(&mut front, &mut clock, "world_map", "btn_close");
    assert!(!visible(&front, "world_map"));
}

#[test]
fn t_wkc_03_war_map_gate_projections_capture_flags_and_sparse_scores() {
    use cs_client::session::{
        m10::ClientMessage as M10,
        stub::WorldRequest,
        war::{NationCount, NationScore, ObjectiveOwner, WarPhase},
    };

    let controls = children(&[
        ("toggle", "button", [0, 290, 48, 318]),
        ("total", "text", [50, 290, 112, 318]),
        ("score", "text", [115, 290, 170, 318]),
        ("total2", "text", [175, 290, 230, 318]),
    ]);
    let map = format!("{MAP}{controls}");
    let mut base_minimap = children(&[
        ("Img_MiniMap", "image", [0, 0, 160, 130]),
        ("whole", "image", [170, 0, 350, 130]),
        ("a00", "area", [200, 25, 220, 40]),
        ("Btn_ZoomIn", "button", [0, 132, 30, 154]),
    ]);
    base_minimap += &node(
        "root.children",
        "Img_MiniMapBackground",
        "image",
        [0, 0, 350, 130],
    );
    base_minimap += "texture='tex/mini-frame.ktx2'\n";
    let quest = r#"
[wkc]
wait_timeout=0.4
no_reply='war_test.timeout'
objective_own='war_test.own'
objective_other='war_test.other'
counts_line='war_test.counts'
objective_route='chat'
objective_flags=[{war=8,index=0,slot=3,textures=[{owner=1,texture='tex/standard.ktx2'}]}]
[[wkc.war_map]]
window='world_map'
zones=[14]
page=2
group='local'
totals={'1'='total','2'='total2'}
scores={'1'='score'}
toggle='toggle'
labels={style='ui',colour=4294902015}
pictures=[{owner=2,texture='tex/blue.ktx2',uv=[0,0,16,16]},{owner=1,texture='tex/red.ktx2',uv=[0,0,16,16]}]
[[wkc.war_map]]
window='minimap'
zones=[14]
start_shown=false
pictures=[{owner=1,texture='tex/mini-red.ktx2',uv=[0,0,16,16]}]
"#;
    for full_view in [false, true] {
        let profile = if full_view {
            format!("{quest}\nfull_view='whole'")
        } else {
            quest.into()
        };
        let source = guide_source(&[("world_map", &map), ("minimap", &base_minimap)], MAP_PROFILE, "",
            "bind=[{action='wkc.war_map',keys=['F10']}]")
            .with(cs_profile::MANIFEST_ID,"name='war-map-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','wkc']")
            .with("profile/wkc.toml", profile)
            .with("strings/en/war_test.toml", r#"
"war_test.timeout"="No objectives reply"
"war_test.own"="Secured {objective}"
"war_test.other"="Lost {objective}"
"war_test.counts"="{zone}: {total} ({count.1}/{count.2})"
"war_test.objective"="Bridge"
"#);
        let snapshot = |owners| ServerMessage::WarObjectives { war: 8, owners };
        let score = |scores| ServerMessage::WarScore { war: 8, scores };
        let request = M10::WarInfoRequest { war: 8 };
        let action = |action| ClientMessage::Emote { action };
        let script = WorldScript::new(OWN)
            .at(
                0,
                ServerMessage::EventMarks {
                    war: 8,
                    npcs: vec![],
                    player: Some(OWN),
                },
            )
            .at(
                0,
                ServerMessage::WarState {
                    war: 8,
                    state: WarPhase::Open,
                    zones: vec![14],
                    seconds: Some(900),
                    winner: None,
                    last_winner: None,
                },
            )
            .at(0, score(vec![NationScore { nation: 1, score: 99 }]))
            .on_send(
                request.clone(),
                [(8, snapshot(vec![ObjectiveOwner { index: 0, owner: 2 }]))],
            )
            .on_send(request.clone(), [])
            .on_send(
                action(2),
                [
                    (
                        0,
                        ServerMessage::WarObjectiveChange {
                            war: 8,
                            index: 0,
                            owner: 1,
                        },
                    ),
                    (0, score(vec![NationScore { nation: 1, score: -7 }])),
                    (
                        0,
                        ServerMessage::WarCounts {
                            war: 8,
                            zone: 14,
                            counts: vec![NationCount {
                                nation: 1,
                                players: 4,
                            }],
                        },
                    ),
                ],
            )
            .on_send(action(3), [(0, snapshot(Vec::new()))])
            .on_send(action(4), [(0, score(Vec::new()))]);
        use cs_profile::ProfileSource;
        let hud_path = cs_profile::engine::hud::FILE;
        let bytes = source.read(hud_path, cs_profile::MAX_FILE_BYTES).unwrap();
        let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
        hud.insert(
            "minimap".into(),
            toml::Value::Table("zoom=1.0\nzoom_step=4.0\nalpha_steps=2".parse().unwrap()),
        );
        let source = source.with(hud_path, toml::to_string(&hud).unwrap());
        let (mut front, mut clock, recording) = movement_session_from(script, &source, |content| {
            map_tables(content);
            add_quest_table(
                content,
                "zones",
                "[[row]]\nid=14\nname='fixture.title'\nlabel='fixture.title'\nzone='zones/a.cszone'\nenvironment='env/a.csenv'\nminimap='tex/region.ktx2'",
            );
            add_quest_table(
                content,
                "war_objectives",
                r#"
[[row]]
id=5
war=8
index=0
kind='flag'
zone=14
points=6
name='war_test.objective'
area=[-150.0,-20.0,12.5,10.0]
"#,
            );
        });
        let mut zone = crate::linked_zone("fixture");
        zone.header.map_min = [-100.0, -50.0];
        zone.header.map_max = [100.0, 50.0];
        front.update_hud_zone(14, &zone, [0.0; 3]);
        show(&mut front, &mut clock, "world_map");
        ui_click_dynamic(&mut front, &mut clock, "world_map", "toggle");
        assert!(!kind_node(&front, "world_map", "score").hidden);
        let totals = |front: &FrontRuntime| {
            ["total", "total2"].map(|path| {
                kind_node(front, "world_map", path)
                    .text
                    .clone()
                    .unwrap_or_default()
            })
        };
        // Q-1923: before any objective record (the reply is still on its way) both nations' totals show 0.
        assert_eq!(totals(&front), ["0", "0"]);
        for _ in 0..6 {
            clock.run(&mut front);
        }
        assert_eq!(
            kind_node(&front, "world_map", "score")
                .text
                .as_deref()
                .unwrap_or_default(),
            ""
        );
        assert_eq!(totals(&front), ["0", "6"]);
        let [map_left, _, _, _] = kind_node(&front, "world_map", "local/area").rect;
        assert_eq!(map_marker(&mut front, "tex/blue.ktx2")[0][0], map_left as f32);
        front.send_world(action(2)).unwrap();
        clock.run(&mut front);
        assert_eq!(
            kind_node(&front, "world_map", "total")
                .text
                .as_deref()
                .unwrap_or_default(),
            "6"
        );
        assert_eq!(totals(&front), ["6", "0"]);
        assert_eq!(
            kind_node(&front, "world_map", "score")
                .text
                .as_deref()
                .unwrap_or_default(),
            "-7"
        );
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(false)
                .any(|line| line.text == "Secured Bridge")
        );
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == "Field work: 4 (4/0)")
        );
        assert_eq!(front.world_flag_emblems().len(), 1);
        tap(&mut front, &mut clock, KeyCode::F10);
        assert!(map_marker(&mut front, "tex/red.ktx2").is_empty());
        ui_click_dynamic(&mut front, &mut clock, "world_map", "toggle");
        assert_eq!(map_marker(&mut front, "tex/red.ktx2").len(), 1);
        ui_click(&mut front, &mut clock, "world_map", "btn_close");
        show(&mut front, &mut clock, "minimap");
        tap(&mut front, &mut clock, KeyCode::F10);
        let rect = map_marker(&mut front, "tex/mini-red.ktx2")[0];
        let authored = kind_node(&front, "minimap", "a00").rect.map(|v| v as f32);
        assert_eq!(rect == authored, full_view);
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        for (asset, alpha) in [
            ("tex/region.ktx2", 127),
            ("tex/mini-frame.ktx2", 127),
            ("tex/mini-red.ktx2", if full_view { 127 } else { 255 }),
        ] {
            assert_eq!(
                draw.quads
                    .iter()
                    .find(|quad| quad.texture.asset_id() == Some(asset))
                    .unwrap()
                    .colour
                    >> 24,
                alpha
            );
        }
        let triangles = draw
            .quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::SolidTriangle)
            .collect::<Vec<_>>();
        assert!(triangles.iter().all(|quad| quad.colour >> 24 == 255));
        let squares = draw
            .quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::Solid && quad.colour == u32::MAX);
        let wanted = if full_view { 2.0 } else { 5.0 };
        assert!(
            squares
                .into_iter()
                .any(|quad| (quad.rect[2] - quad.rect[0] - wanted).abs() < 0.01)
        );
        ui_click_dynamic(&mut front, &mut clock, "minimap", "Btn_ZoomIn");
        assert_eq!(map_marker(&mut front, "tex/mini-red.ktx2")[0] == rect, full_view);
        show(&mut front, &mut clock, "world_map");
        for _ in 0..12 {
            clock.run(&mut front);
        }
        assert_eq!(
            recording
                .requests()
                .iter()
                .filter(|entry| entry.request == WorldRequest::M10(request.clone()))
                .count(),
            2
        );
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == "No objectives reply")
        );
        front.send_world(action(3)).unwrap();
        clock.run(&mut front);
        assert_eq!(
            kind_node(&front, "world_map", "total")
                .text
                .as_deref()
                .unwrap_or_default(),
            "0"
        );
        assert_eq!(
            kind_node(&front, "world_map", "score")
                .text
                .as_deref()
                .unwrap_or_default(),
            "-7"
        );
        assert!(map_marker(&mut front, "tex/red.ktx2").is_empty());
        assert!(front.world_flag_emblems().is_empty());
        front.send_world(action(4)).unwrap();
        clock.run(&mut front);
        assert_eq!(
            kind_node(&front, "world_map", "score")
                .text
                .as_deref()
                .unwrap_or_default(),
            ""
        );
    }
}

// WKC-021 (Q-1918, Q-1919, Q-1923): before an objective's first owner record the row's `default_owner` picture shows on
// every objective with an area (nothing without `default_owner`); a record replaces it for that objective only.
// `totals` count recorded owners only: 0 for both nations before any record, the owner's points after one. The
// `toggle`, listed in `show`, stays shown in a listed zone with the layer off and turns it back on; in a window that
// shows no listed zone it stays hidden like the other `show` controls.
#[test]
fn t_wkc_03_war_map_default_owner_and_toggle_shown_in_listed_zone() {
    use cs_client::session::war::WarPhase;

    let mut minimap = children(&[
        ("Img_MiniMap", "image", [0, 0, 160, 130]),
        ("whole", "image", [170, 0, 350, 130]),
        ("a00", "area", [200, 25, 220, 40]),
        ("a01", "area", [240, 60, 260, 75]),
        ("Btn_WarMap", "button", [0, 132, 30, 154]),
        ("total1", "text", [32, 132, 62, 154]),
        ("total2", "text", [64, 132, 94, 154]),
    ]);
    minimap += &node(
        "root.children",
        "Img_MiniMapBackground",
        "image",
        [0, 0, 350, 130],
    );
    for (zones, default_owner) in [("[14]", true), ("[14]", false), ("[15]", true)] {
        let listed = zones == "[14]";
        let mut profile = format!(
            "[[wkc.war_map]]\nwindow='minimap'\nzones={zones}\nfull_view='whole'\ntoggle='Btn_WarMap'\n\
             show=['Btn_WarMap']\ntotals={{'1'='total1','2'='total2'}}\npictures=[{{owner=1,texture='tex/mini-red.ktx2',uv=[0,0,16,16]}},\
             {{owner=2,texture='tex/mini-blue.ktx2',uv=[0,0,16,16]}}]\n"
        );
        if default_owner {
            profile += "default_owner=2\n";
        }
        let source = guide_source(&[("minimap", &minimap)], MAP_PROFILE, "", "bind=[{action='wkc.war_map',keys=['F10']}]")
            .with(cs_profile::MANIFEST_ID, "name='war-map-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','wkc']")
            .with("profile/wkc.toml", profile);
        use cs_profile::ProfileSource;
        let hud_path = cs_profile::engine::hud::FILE;
        let bytes = source.read(hud_path, cs_profile::MAX_FILE_BYTES).unwrap();
        let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
        hud.insert(
            "minimap".into(),
            toml::Value::Table("zoom=1.0\nzoom_step=4.0".parse().unwrap()),
        );
        let source = source.with(hud_path, toml::to_string(&hud).unwrap());
        let change = ClientMessage::Emote { action: 2 };
        let script = WorldScript::new(OWN)
            .at(
                0,
                ServerMessage::WarState {
                    war: 8,
                    state: WarPhase::Open,
                    zones: vec![14, 15],
                    seconds: None,
                    winner: None,
                    last_winner: None,
                },
            )
            .on_send(
                change.clone(),
                [(
                    0,
                    ServerMessage::WarObjectiveChange {
                        war: 8,
                        index: 0,
                        owner: 1,
                    },
                )],
            );
        let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
            map_with_minimap(content);
            add_quest_table(
                content,
                "war_objectives",
                "[[row]]\nid=5\nwar=8\nindex=0\nkind='flag'\nzone=14\npoints=6\n\
                 [[row]]\nid=6\nwar=8\nindex=1\nkind='flag'\nzone=14\npoints=4\n\
                 [[row]]\nid=7\nwar=8\nindex=2\nkind='flag'\nzone=14\npoints=3\n",
            );
        });
        let mut zone = crate::linked_zone("fixture");
        zone.header.map_min = [-100.0, -50.0];
        zone.header.map_max = [100.0, 50.0];
        front.update_hud_zone(14, &zone, [0.0; 3]);
        show(&mut front, &mut clock, "minimap");
        for _ in 0..3 {
            clock.run(&mut front);
        }
        let area = |front: &FrontRuntime, path| kind_node(front, "minimap", path).rect.map(|v| v as f32);
        let [a00, a01] = [area(&front, "a00"), area(&front, "a01")];
        let blue = |front: &mut FrontRuntime| map_marker(front, "tex/mini-blue.ktx2");
        let red = |front: &mut FrontRuntime| map_marker(front, "tex/mini-red.ktx2");
        let totals = |front: &FrontRuntime| {
            ["total1", "total2"]
                .map(|path| kind_node(front, "minimap", path).text.clone().unwrap_or_default())
        };
        if !listed {
            // Outside a listed zone the toggle follows `show`: hidden, and the layer draws nothing.
            assert!(!visible_control(&front, "minimap", "Btn_WarMap"));
            tap(&mut front, &mut clock, KeyCode::F10);
            assert!(!visible_control(&front, "minimap", "Btn_WarMap"));
            assert!(blue(&mut front).is_empty());
            continue;
        }
        // Before any owner record: the default owner on both objectives with an area, none on the third.
        assert_eq!(
            blue(&mut front),
            if default_owner { vec![a00, a01] } else { vec![] }
        );
        assert!(red(&mut front).is_empty());
        // Q-1923: with no owner record both totals show 0; `default_owner` does not count.
        assert_eq!(totals(&front), ["0", "0"]);
        front.send_world(change).unwrap();
        for _ in 0..3 {
            clock.run(&mut front);
        }
        assert_eq!(red(&mut front), [a00]);
        assert_eq!(blue(&mut front), if default_owner { vec![a01] } else { vec![] });
        assert_eq!(totals(&front), ["6", "0"]);
        // The toggle stays shown with the layer off, and turns it back on.
        assert!(visible_control(&front, "minimap", "Btn_WarMap"));
        ui_click_dynamic(&mut front, &mut clock, "minimap", "Btn_WarMap");
        assert!(red(&mut front).is_empty());
        assert!(!visible_control(&front, "minimap", "whole"));
        assert!(visible_control(&front, "minimap", "Btn_WarMap"));
        ui_click_dynamic(&mut front, &mut clock, "minimap", "Btn_WarMap");
        assert_eq!(red(&mut front), [a00]);
        assert!(visible_control(&front, "minimap", "Btn_WarMap"));
    }
}

struct WarMapPlatform;

impl cs_ui::UiPlatform for WarMapPlatform {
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
struct WarMapSounds<'a> {
    front: &'a mut FrontRuntime,
    sounds: Vec<String>,
}

impl cs_engine::frame::FrameHost for WarMapSounds<'_> {
    fn step(&mut self, step: cs_engine::frame::FrameStep, time: cs_engine::clock::FrameTime) {
        if step == cs_engine::frame::FrameStep::Ui {
            let frame = self.front.run_ui(&mut WarMapPlatform);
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

// WKC-021, UIS-030 (Q-2088): with the layer on in a listed zone, a push button inside a group that `show` lists keeps
// its hover under a resting cursor from frame to frame, and its hover sound plays once: the layer's controls are
// hidden and shown only when their state changes, so UIS-030's hide rule never resets the button.
#[test]
fn t_wkc_03_q2088_a_layer_groups_button_keeps_its_hover_under_a_resting_cursor() {
    const HOVER: &str = "sound/layer-hover.ogg";
    let mut minimap = children(&[
        ("Img_MiniMap", "image", [0, 0, 160, 130]),
        ("whole", "image", [170, 0, 350, 130]),
        ("Btn_WarMap", "button", [0, 132, 30, 154]),
        ("grp_layer", "window", [40, 132, 160, 154]),
    ]);
    minimap += &node("root.children.children", "btn_layer", "button", [0, 0, 40, 22]);
    minimap += &format!("sounds={{hover='{HOVER}'}}\n");
    minimap += &node(
        "root.children",
        "Img_MiniMapBackground",
        "image",
        [0, 0, 350, 130],
    );
    let profile = "[[wkc.war_map]]\nwindow='minimap'\nzones=[14]\nfull_view='whole'\ntoggle='Btn_WarMap'\n\
                   show=['grp_layer']\n";
    let source = guide_source(&[("minimap", &minimap)], MAP_PROFILE, "", "bind=[{action='wkc.war_map',keys=['F10']}]")
        .with(cs_profile::MANIFEST_ID, "name='war-map-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','wkc']")
        .with("profile/wkc.toml", profile);
    use cs_profile::ProfileSource;
    let hud_path = cs_profile::engine::hud::FILE;
    let bytes = source.read(hud_path, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    hud.insert(
        "minimap".into(),
        toml::Value::Table("zoom=1.0\nzoom_step=4.0".parse().unwrap()),
    );
    let source = source.with(hud_path, toml::to_string(&hud).unwrap());
    let script = WorldScript::new(OWN).at(
        0,
        ServerMessage::WarState {
            war: 8,
            state: cs_client::session::war::WarPhase::Open,
            zones: vec![14],
            seconds: None,
            winner: None,
            last_winner: None,
        },
    );
    let (mut front, mut clock, _) = movement_session_from(script, &source, map_with_minimap);
    let mut zone = crate::linked_zone("fixture");
    zone.header.map_min = [-100.0, -50.0];
    zone.header.map_max = [100.0, 50.0];
    front.update_hud_zone(14, &zone, [0.0; 3]);
    show(&mut front, &mut clock, "minimap");
    for _ in 0..3 {
        clock.run(&mut front);
    }
    // The layer is on in a listed zone: the group and its button show.
    assert!(visible_control(&front, "minimap", "grp_layer/btn_layer"));
    let [x, y] = point(&front, "minimap", "grp_layer/btn_layer", [0.5, 0.5]);
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
    let mut probe = WarMapSounds {
        front: &mut front,
        sounds: Vec::new(),
    };
    for frame in 0..4 {
        clock.run(&mut probe);
        assert_eq!(
            kind_node(probe.front, "minimap", "grp_layer/btn_layer").button_visual,
            cs_ui::tree::ButtonVisual::Hover,
            "frame {frame}"
        );
    }
    let hovers = probe.sounds.iter().filter(|sound| *sound == HOVER).count();
    assert_eq!(hovers, 1, "{:?}", probe.sounds);
}

// WKC-021 (Q-1928): while the layer shows the whole-zone view, the `full_view` image draws its own texture and texel
// `uv` over its rectangle (LAY-022) with HUD-153's alpha, before the background image, and the zone's `minimap`
// picture is not drawn; an image with no texture is filled by the whole zone picture. Hiding the layer returns to
// the zone picture over `Img_MiniMap`.
#[test]
fn t_wkc_03_war_map_full_view_draws_its_own_image() {
    for textured in [true, false] {
        let mut minimap = children(&[
            ("Img_MiniMap", "image", [0, 0, 160, 130]),
            ("whole", "image", [170, 0, 350, 130]),
        ]);
        if textured {
            minimap += "texture='tex/war-view.ktx2'\nuv=[4,8,68,40]\n";
        }
        minimap += &node(
            "root.children",
            "Img_MiniMapBackground",
            "image",
            [0, 0, 350, 130],
        );
        minimap += "texture='tex/mini-frame.ktx2'\n";
        let source = guide_source(&[("minimap", &minimap)], MAP_PROFILE, "", "bind=[{action='wkc.war_map',keys=['F10']}]")
            .with(cs_profile::MANIFEST_ID, "name='war-map-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','helper_ui','quests_party_ui','wkc']")
            .with("profile/wkc.toml", "[[wkc.war_map]]\nwindow='minimap'\nzones=[14]\nfull_view='whole'\n");
        use cs_profile::ProfileSource;
        let hud_path = cs_profile::engine::hud::FILE;
        let bytes = source.read(hud_path, cs_profile::MAX_FILE_BYTES).unwrap();
        let mut hud: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
        hud.insert(
            "minimap".into(),
            toml::Value::Table("zoom=1.0\nzoom_step=4.0\nalpha_steps=2".parse().unwrap()),
        );
        let source = source.with(hud_path, toml::to_string(&hud).unwrap());
        let (mut front, mut clock, _) =
            movement_session_from(WorldScript::new(OWN), &source, map_with_minimap);
        let mut zone = crate::linked_zone("fixture");
        zone.header.map_min = [-100.0, -50.0];
        zone.header.map_max = [100.0, 50.0];
        front.update_hud_zone(14, &zone, [0.0; 3]);
        show(&mut front, &mut clock, "minimap");
        for _ in 0..3 {
            clock.run(&mut front);
        }
        assert!(visible_control(&front, "minimap", "whole"));
        let rect = |front: &FrontRuntime, path| kind_node(front, "minimap", path).rect.map(|v| v as f32);
        let quads = |front: &mut FrontRuntime| {
            let mut draw = UiDrawList::default();
            front.draw_ui(&mut draw);
            draw.quads
        };
        let find = |quads: &[cs_ui::draw::UiQuad], asset| {
            quads
                .iter()
                .enumerate()
                .filter(|(_, quad)| quad.texture.asset_id() == Some(asset))
                .map(|(index, quad)| (index, quad.rect, quad.uv, quad.colour >> 24))
                .collect::<Vec<_>>()
        };
        let whole = rect(&front, "whole");
        let drawn = quads(&mut front);
        let [(frame, ..)] = find(&drawn, "tex/mini-frame.ktx2")[..] else {
            panic!("one background quad");
        };
        let (image, region) = (find(&drawn, "tex/war-view.ktx2"), find(&drawn, "tex/region.ktx2"));
        if textured {
            assert_eq!(region, []);
            let [(index, quad_rect, uv, alpha)] = image[..] else {
                panic!("one full view image quad, got {image:?}");
            };
            assert_eq!((quad_rect, uv, alpha), (whole, [4.0, 8.0, 68.0, 40.0], 127));
            assert!(index < frame);
        } else {
            assert_eq!(image, []);
            let [(index, quad_rect, uv, alpha)] = region[..] else {
                panic!("one zone picture quad, got {region:?}");
            };
            assert_eq!((quad_rect, uv, alpha), (whole, [0.0, 0.0, 1.0, 1.0], 127));
            assert!(index < frame);
        }
        // Hiding the layer returns to the zone picture over `Img_MiniMap`.
        tap(&mut front, &mut clock, KeyCode::F10);
        assert!(!visible_control(&front, "minimap", "whole"));
        let drawn = quads(&mut front);
        assert_eq!(find(&drawn, "tex/war-view.ktx2"), []);
        let normal = find(&drawn, "tex/region.ktx2");
        assert_eq!(normal.len(), 1);
        assert_eq!(normal[0].1, rect(&front, "Img_MiniMap"));
    }
}
