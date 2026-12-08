//! M12 war presentation exercised through the existing world and front stubs.

use super::*;
use crate::{FrameLoop, FrontContent, FrontRuntime, OTHER, Screen, movement_session_from};
use cs_engine::{
    clock::FrameTime,
    frame::{FrameHost, FrameStep},
};
use cs_formats::{
    layout,
    table::{KeyRef, Table, source},
};
use cs_platform::input::{ButtonState, CursorPosition, InputEvent, MouseButton};
use cs_profile::{MemorySource, ProfileSource};
use cs_ui::{tree::UiNode, windows::UiWindow};

const TIMER: &str = "
[[root.children]]
id='str_time'
kind='text'
rect=[0,0,80,14]
font={role='ui',size=12}
[[root.children]]
id='str_note'
kind='text'
rect=[0,14,80,25]
font={role='ui',size=12}
text={literal='Default note'}
";

pub(super) fn fixture(profile: &str, windows: &[(&str, [i32; 4], &str)], strings: &str) -> MemorySource {
    let mut source = cs_testdata::hud::source(cs_testdata::hud::HUD, false)
        .unwrap()
        .with(
            cs_profile::MANIFEST_ID,
            "name='war-wave-a'\nversion='1.0.0'\nprofile_api='1.13'\n[parts]\nvalues=['hud','effects','wkc']",
        )
        .with("profile/wkc.toml", profile)
        .with("strings/en/war_test.toml", strings);
    let bytes = source
        .read(layout::registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
        .unwrap();
    let mut registry: toml::Table = std::str::from_utf8(&bytes).unwrap().parse().unwrap();
    for (name, rect, nodes) in windows {
        let asset = format!("ui/war_test/{name}.cslayout");
        registry.insert(
            (*name).into(),
            toml::Value::Table(toml::Table::from_iter([
                ("layout".into(), asset.clone().into()),
                ("template".into(), (*name == "war_timer").into()),
            ])),
        );
        source.insert(
            asset,
            format!(
                "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect={rect:?}\n{nodes}"
            ),
        );
    }
    source.with(layout::registry::ASSET_ID, toml::to_string(&registry).unwrap())
}

pub(super) fn table(content: &mut FrontContent, name: &str, rows: &str) {
    let tables = cs_profile::engine::engine_tables().unwrap();
    let schema = tables.get(name).unwrap();
    let result = source::compile_with_schema(
        schema,
        &format!("tables/{name}.toml"),
        rows.as_bytes(),
        &|_: &str, _: KeyRef<'_>| cs_formats::table::Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    content.tables.insert(
        name.into(),
        Table::from_bytes_expecting(&result.bytes, schema).unwrap(),
    );
}

pub(super) fn node<'a>(window: &'a UiWindow, path: &str) -> &'a UiNode {
    window
        .tree
        .node(window.tree.find(path.split('/')).unwrap())
        .unwrap()
}

pub(super) fn window<'a>(front: &'a FrontRuntime, name: &str) -> &'a UiWindow {
    front
        .ui
        .windows
        .window(front.ui.windows.named_window(name).unwrap())
        .unwrap()
}

fn show(front: &mut FrontRuntime, name: &str) {
    let id = front.ui.windows.create(name, 1).unwrap();
    front.ui.windows.show(id, true);
}

fn frame(front: &mut FrontRuntime, now: f64) {
    let time = FrameTime {
        number: (now * 60.0) as u64,
        now,
        dt: 0.05,
        clamped: false,
        fixed: true,
    };
    for step in [
        FrameStep::Begin,
        FrameStep::Completions,
        FrameStep::Network,
        FrameStep::Ui,
        FrameStep::Screen,
        FrameStep::Send,
        FrameStep::End,
    ] {
        front.step(step, time);
    }
}

fn request(front: &mut FrontRuntime, clock: &mut FrameLoop, action: u16) {
    front.send_world(World::Emote { action }).unwrap();
    clock.run(front);
}

fn press(front: &mut FrontRuntime, clock: &mut FrameLoop, name: &str, button: &str) {
    let [l, t, r, b] = node(window(front, name), button).rect;
    let position = CursorPosition {
        x: f64::from(l + r) * 0.5,
        y: f64::from(t + b) * 0.5,
    };
    front.queue_input(InputEvent::CursorMoved(position));
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        position,
        synthetic: false,
    });
    clock.run(front);
}

fn timer(slot: u8, kind: u16, seconds: Option<u32>, value: Option<i32>) -> S {
    S::Timer {
        slot,
        kind,
        seconds,
        value,
    }
}

fn timers(front: &FrontRuntime) -> Vec<(String, [i32; 4])> {
    let mut rows: Vec<_> = front
        .ui
        .windows
        .visible()
        .filter(|(_, w)| w.name() == "war_timer")
        .map(|(_, w)| (node(w, "str_time").text.clone().unwrap(), w.rect()))
        .collect();
    rows.sort_by_key(|(_, rect)| std::cmp::Reverse(rect[1]));
    rows
}

#[test]
fn t_wkc_02_timers_follow_live_clock_inventory_and_visibility() {
    let source = fixture(
        r#"
[wkc.timer]
slots=6
anchor='timer_anchor/pin'
rise=[0,1,2,3,4,5]
"#,
        &[
            ("war_timer", [100, 120, 180, 145], TIMER),
            (
                "timer_anchor",
                [100, 200, 180, 260],
                "[[root.children]]\nkind='area'\narea_kind='group'\nid='pin'\nrect=[4,5,20,19]",
            ),
            ("world_map", [0, 0, 120, 150], ""),
        ],
        "\"war_test.timer\"='Left {mm}/{ss}'\n\"war_test.value\"='{value:int}'",
    );
    let item = |serial, count| cs_client::session::messages::ItemInst {
        serial,
        item: 42,
        count,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    };
    let script = WorldScript::new(OWN)
        .on_send(
            World::Emote { action: 1 },
            [
                (0, timer(0, 1, Some(3_700), None)),
                (0, timer(1, 2, Some(3_700), None)),
                (0, timer(2, 3, None, Some(-4))),
                (0, timer(3, 4, None, None)),
                (0, timer(4, 5, None, None)),
                (0, timer(5, 6, None, Some(10))),
                (0, timer(7, 1, Some(3_700), None)),
                (
                    0,
                    S::Inventory {
                        money: 0,
                        weight: 0,
                        capacity: 99,
                        areas: vec![cs_client::session::messages::AreaSize { area: 1, size: 4 }],
                        slots: vec![
                            cs_client::session::messages::ItemSlot {
                                pos: Pos { area: 1, index: 0 },
                                inst: item(1, 3),
                            },
                            cs_client::session::messages::ItemSlot {
                                pos: Pos { area: 1, index: 1 },
                                inst: item(2, 7),
                            },
                        ],
                    },
                ),
            ],
        )
        .on_send(World::Emote { action: 2 }, [(0, timer(5, 6, None, Some(1)))])
        .on_send(
            World::Emote { action: 3 },
            [
                (0, timer(5, 0, None, None)),
                (
                    0,
                    S::ZoneChange {
                        zone: 15,
                        position: [0.0; 3],
                        heading: 0.0,
                    },
                ),
            ],
        )
        .on_send(
            World::Emote { action: 4 },
            [(
                0,
                S::ZoneChange {
                    zone: 14,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            )],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        table(
            content,
            "timer_kinds",
            r#"
[[row]]
id=1
format='hours_minutes'
hidden_by=['world_map']
[[row]]
id=2
format='minutes_seconds'
text='war_test.timer'
hidden_by=[]
[[row]]
id=3
format='value'
text='war_test.value'
hide_outside=[14]
[[row]]
id=4
format='item_count'
items=[42]
[[row]]
id=5
format='item_count'
items=[42]
count='last_stack'
[[row]]
id=6
format='value'
range=[0,10]
exclusive=[2]
"#,
        )
    });
    show(&mut front, "timer_anchor");
    request(&mut front, &mut clock, 1);
    let initial = timers(&front);
    assert_eq!(
        initial.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
        ["01:01", "Left 61/40", "-4", "10", "7"]
    );
    let [left, _, _, bottom] = node(window(&front, "timer_anchor"), "pin").rect;
    assert_eq!(initial[0].1[..2], [left, bottom]);
    assert_eq!(initial[1].1[1], bottom - (initial[0].1[3] - initial[0].1[1]));
    let timer_windows = front.ui.windows.instances_named("war_timer");
    front.ui.windows.hide_all();
    assert!(timers(&front).is_empty());
    front
        .ui
        .windows
        .show_without_opening(front.ui.windows.named_window("timer_anchor").unwrap(), true);
    for id in timer_windows {
        front.ui.windows.show_without_opening(id, true);
    }
    assert_eq!(timers(&front), initial);
    show(&mut front, "world_map");
    clock.run(&mut front);
    assert!(timers(&front).is_empty());
    let map = front.ui.windows.named_window("world_map").unwrap();
    front.ui.windows.hide_immediately(map);
    request(&mut front, &mut clock, 2);
    assert!(!timers(&front).iter().any(|(s, _)| s == "-4"));
    request(&mut front, &mut clock, 3);
    crate::run_until(&mut front, &mut clock, |f| {
        f.screen() == Screen::World && f.world_player().unwrap().zone == 15
    });
    clock.run(&mut front);
    assert!(!timers(&front).iter().any(|(s, _)| s == "-4"));
    request(&mut front, &mut clock, 4);
    crate::run_until(&mut front, &mut clock, |f| {
        f.screen() == Screen::World && f.world_player().unwrap().zone == 14
    });
    clock.run(&mut front);
    assert!(timers(&front).iter().any(|(s, _)| s == "-4"));
    frame(&mut front, 3_702.0);
    assert_eq!(timers(&front)[0].0, "00:00");
    assert_eq!(timers(&front)[1].0, "Left 00/00");
}

const BOARD: &str = r#"
[[root.children]]
kind='window'
id='ranked'
rect=[0,0,270,60]
[[root.children.children]]
kind='image'
id='row_mark_00'
rect=[6,6,22,22]
uv=[0,0,16,16]
[[root.children.children]]
kind='text'
id='row_id_00'
rect=[24,6,120,24]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='row_clan_00'
rect=[125,6,190,24]
font={role='ui',size=12}
[[root.children.children]]
kind='text'
id='row_work_00'
rect=[200,6,260,24]
font={role='ui',size=12}
[[root.children]]
kind='button'
id='btn_close'
rect=[230,60,270,80]
"#;

#[test]
fn t_wkc_04_points_title_and_board_replace_cells_and_close_on_press() {
    let mut fixture = fixture(
        r#"
[wkc]
titles=[{title=5,text='war_test.title'}]
zone_rule_not=[4]
[wkc.windows.vote_board]
number='02'
[wkc.board]
empty='war_test.empty'
"#,
        &[
            ("vote_board", [0, 0, 280, 90], BOARD),
            (
                "status",
                [15, 30, 200, 150],
                r#"
[[root.children]]
kind='button'
id='tab_stats'
rect=[0,0,80,18]
"#,
            ),
            (
                "status_page",
                [18, 50, 195, 135],
                r#"
[[root.children]]
kind='text'
id='points'
rect=[5,30,150,50]
font={role='ui',size=12}
[[root.children]]
kind='text'
id='month'
rect=[5,55,150,75]
font={role='ui',size=12}
"#,
            ),
        ],
        r#"
"war_test.title"="Pathfinder"
"war_test.work"="Work {value}"
"war_test.empty"="The board is empty"
"war_test.points"="Points {stat.national_points}"
"war_test.month"="Monthly {stat.national_points_month}"
"war_test.warning"="Bank your points"
"#,
    )
    .with(
        cs_profile::engine::items_ui::FILE,
        r#"
[iwn.status]
tabs=[{control='tab_stats',window='status_page'}]
lines=[{control='points',text='war_test.points'}, {control='month',text='war_test.month'}]
warnings=[{when='stat.national_points >= 9',text='war_test.warning',zone_rule_not=true}]
"#,
    );
    fixture.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip"="Cannot equip"
"items.destroy_confirm"="Destroy?"
"items.count.quantity"="Quantity"
"#,
    );
    let tables = cs_profile::engine::engine_tables().unwrap();
    let stats = source::compile_with_schema(
        tables.get("stats").unwrap(),
        "tables/stats.toml",
        b"[[row]]\nid=31\nkey='national_points'\n[[row]]\nid=32\nkey='national_points_month'",
        &cs_formats::table::NoResolver,
        &Default::default(),
    )
    .unwrap();
    fixture.insert("tables/stats.cstbl", stats.bytes);
    let hud_strings = "strings/en/hud.toml";
    let strings = fixture.read(hud_strings, cs_profile::MAX_FILE_BYTES).unwrap();
    let mut strings: toml::Table = std::str::from_utf8(&strings).unwrap().parse().unwrap();
    strings.insert("hud.plate.report".into(), "Flagged".into());
    fixture.insert(hud_strings, toml::to_string(&strings).unwrap());
    let board = |sections| S::Board { npc: OTHER, sections };
    let section = |rows| BoardSection { section: 3, rows };
    let rule = |hostility| S::ZoneRules {
        zone: 14,
        hostility,
        trade_other_nations: false,
        talk_other_nations: false,
        tax_percent: 0,
        flags: 0,
    };
    let script = WorldScript::new(OWN)
        .at(0, rule(Some(4)))
        .at(
            0,
            S::SelfStats {
                hp: 10,
                hp_max: 10,
                mp: 4,
                mp_max: 4,
                stats: vec![StatValue { id: 31, value: 9 }, StatValue { id: 32, value: -1 }],
                experience: 0,
                hp_source: None,
                attack_interval: None,
            },
        )
        .at(
            0,
            S::EntityStanding {
                id: OWN,
                standing: Standing { title: 5, flags: 1 },
            },
        )
        .on_send(
            World::Emote { action: 1 },
            [(
                0,
                board(vec![section(vec![
                    BoardRow {
                        row: 8,
                        name: "Out of range".into(),
                        clan: None,
                        value: None,
                    },
                    BoardRow {
                        row: 0,
                        name: "Practice captain".into(),
                        clan: Some(clan()),
                        value: Some(-7),
                    },
                ])]),
            )],
        )
        .on_send(
            World::Emote { action: 2 },
            [
                (
                    0,
                    board(vec![section(vec![BoardRow {
                        row: 0,
                        name: String::new(),
                        clan: None,
                        value: Some(0),
                    }])]),
                ),
                (0, rule(None)),
                // IWN-033 tests warnings again on a change of a stat they name, not on a zone rule
                // change (Q-1600).
                (
                    0,
                    S::SelfStats {
                        hp: 10,
                        hp_max: 10,
                        mp: 4,
                        mp_max: 4,
                        stats: vec![StatValue { id: 31, value: 10 }],
                        experience: 0,
                        hp_source: None,
                        attack_interval: None,
                    },
                ),
            ],
        )
        .on_send(World::Emote { action: 3 }, [(0, board(Vec::new()))]);
    let (mut front, mut clock, recording) = movement_session_from(script, &fixture, |content| {
        table(
            content,
            "board_sections",
            "[[row]]\nsection=3\ngroup='ranked'\nprefix='row_'\nrows=1\nvalue_text='war_test.work'",
        );
        table(
            content,
            "stats",
            "[[row]]\nid=31\nkey='national_points'\n[[row]]\nid=32\nkey='national_points_month'",
        );
    });
    show(&mut front, "status");
    clock.run(&mut front);
    assert_eq!(
        node(window(&front, "status_page"), "points").text.as_deref(),
        Some("Points 9")
    );
    assert_eq!(
        node(window(&front, "status_page"), "month").text.as_deref(),
        Some("Monthly -1")
    );
    assert!(
        !front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Bank your points")
    );
    use cs_render::shading::{Camera, Vec3};
    let view = cs_render::hud::world_text::View::new(
        Camera::perspective(Vec3::Y, Vec3::Y + Vec3::Z, Vec3::Y, 1.0, 4.0 / 3.0, 0.1, 100.0).unwrap(),
        cs_platform::window::PixelSize {
            width: 800,
            height: 600,
        },
    );
    let labels = front.world_labels(view, |_| None);
    assert!(labels.iter().any(|label| label.entity == OWN
        && label.lines.iter().any(|line| line.text == "Pathfinder")
        && label.lines.iter().any(|line| line.text == "Flagged")));
    request(&mut front, &mut clock, 1);
    let board = window(&front, "vote_board");
    assert!(board.visible());
    assert_eq!(
        node(board, "ranked/row_id_00").text.as_deref(),
        Some("Practice captain")
    );
    assert_eq!(node(board, "ranked/row_work_00").text.as_deref(), Some("Work -7"));
    request(&mut front, &mut clock, 2);
    let board = window(&front, "vote_board");
    for cell in ["id", "clan", "mark", "work"] {
        assert!(node(board, &format!("ranked/row_{cell}_00")).hidden);
    }
    assert!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "Bank your points")
    );
    press(&mut front, &mut clock, "vote_board", "btn_close");
    assert!(!window(&front, "vote_board").visible());
    assert!(recording.requests().iter().any(|entry| entry.request
        == WorldRequest::World(World::NpcWindowClose {
            npc: OTHER,
            window: NpcWindow::War,
            code: None,
            detail: None
        },)));
    request(&mut front, &mut clock, 3);
    assert_eq!(
        front.ui.messages.focused().unwrap().request().text,
        "The board is empty"
    );
}

#[test]
fn t_wkc_01_event_join_results_use_entry_other_and_unknown() {
    use cs_client::session::scenes::WkcCode;
    for (other_binding, expected) in [
        ("other={text='war_test.other'}", "Other 250"),
        ("", "Unknown 250"),
    ] {
        let fixture = fixture(
            &format!(
                r#"
[wkc]
unknown_result='war_test.unknown'
[wkc.codes.EventJoinResult]
ok={{text='war_test.ok',show='info'}}
{other_binding}
"#
            ),
            &[],
            r#"
"war_test.ok"="Join accepted: {code}"
"war_test.other"="Other {code}"
"war_test.unknown"="Unknown {code}"
"#,
        );
        let join = M10::EventJoin { war: 2, join: true };
        let script = WorldScript::new(OWN)
            .on_send(
                join.clone(),
                [(
                    0,
                    S::EventJoinResult {
                        war: 2,
                        joined: true,
                        code: WkcCode::Ok,
                    },
                )],
            )
            .on_send(
                join,
                [(
                    0,
                    S::EventJoinResult {
                        war: 2,
                        joined: false,
                        code: WkcCode::Unknown(250),
                    },
                )],
            );
        let (mut front, mut clock, _) = movement_session_from(script, &fixture, |_| {});
        assert!(front.request_event_join(2, true));
        clock.run(&mut front);
        assert!(
            front
                .hud()
                .unwrap()
                .chat_lines(true)
                .any(|line| line.text == "Join accepted: ok")
        );
        assert!(front.request_event_join(2, true));
        clock.run(&mut front);
        assert_eq!(front.ui.messages.focused().unwrap().request().text, expected);
    }
}

fn entry_war_state(state: WarPhase, last_winner: Option<u8>) -> S {
    S::WarState {
        war: 9,
        state,
        zones: vec![14],
        last_winner,
        winner: None,
        seconds: None,
    }
}

fn select_for_war_loading(script: WorldScript, handover: &str) -> (FrontRuntime, FrameLoop) {
    let source = fixture(
        "",
        &[
            ("loading_open", [0, 0, 100, 100], ""),
            ("loading_last_winner", [0, 0, 100, 100], ""),
        ],
        "",
    )
    .with(
        "profile/front/front.toml",
        format!(
            "{}\n[select]\nhandover='{handover}'",
            cs_testdata::front::login::FRONT
        ),
    )
    .with(
        "profile/front/loading.toml",
        r#"
[[variants]]
zones=[14]
when='war_open'
window='loading_open'
[[variants]]
zones=[14]
winner=2
when='lost'
window='loading_last_winner'
"#,
    );
    // A frame is shorter than a world tick, so a tick-1 reply can stay queued at entry.
    let (mut front, mut clock, _) =
        crate::prepare_movement_session(stub(script, ""), &source, "0.025", |_| {});
    crate::select_stub_character(&mut front, &mut clock);
    (front, clock)
}

#[test]
fn t_wkc_07_handover_uses_war_state_from_the_entry_tick() {
    for (state, winner, expected) in [
        (WarPhase::Open, None, "loading_open"),
        (WarPhase::Closed, Some(2), "loading_last_winner"),
    ] {
        let state = entry_war_state(state, winner);
        let (mut front, mut clock) =
            select_for_war_loading(WorldScript::new(OWN).at(0, state.clone()), "clip_end");
        crate::run_until(&mut front, &mut clock, |f| f.handover_alpha().is_some());
        assert!(matches!(front.poll_world(), Some(S::EnterWorld { .. })));
        assert_eq!(front.poll_world(), Some(state));

        clock.run(&mut front);
        assert_eq!(front.screen(), Screen::Loading);
        assert_eq!(front.state().visible_windows, [expected]);
    }
}

#[test]
fn t_wkc_07_handover_applies_war_state_waiting_in_the_port() {
    let state = entry_war_state(WarPhase::Open, None);
    let (mut front, mut clock) =
        select_for_war_loading(WorldScript::new(OWN).at(1, state.clone()), "fade_end");
    crate::run_until(&mut front, &mut clock, |f| f.handover_alpha().is_some());
    assert!(matches!(front.poll_world(), Some(S::EnterWorld { .. })));
    assert_eq!(front.poll_world(), None);
    assert!(front.dispatch(crate::ScreenAction::HandoverSkip));

    // The next frame makes the queued reply due before opening the loading window.
    clock.run(&mut front);
    assert_eq!(front.poll_world(), Some(state));
    assert_eq!(front.screen(), Screen::Loading);
    assert_eq!(front.state().visible_windows, ["loading_open"]);
}

#[test]
fn t_wkc_07_later_war_state_keeps_the_chosen_loading_variant() {
    let update = entry_war_state(WarPhase::Closed, Some(2));
    let script = WorldScript::new(OWN)
        .at(0, entry_war_state(WarPhase::Open, None))
        .at(5, update.clone());
    let (mut front, mut clock) = select_for_war_loading(script, "clip_end");
    crate::run_until(&mut front, &mut clock, |f| f.screen() == Screen::Loading);
    assert_eq!(front.state().visible_windows, ["loading_open"]);
    assert!(!crate::drain_world(&mut front).contains(&update));

    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert!(crate::drain_world(&mut front).contains(&update));
    assert_eq!(front.screen(), Screen::Loading);
    assert_eq!(front.state().visible_windows, ["loading_open"]);
}

#[test]
fn t_wkc_07_target_zone_war_state_drives_loading_and_marks() {
    let picture = r#"
[[root.children]]
kind='image'
id='picture'
rect=[0,0,100,100]
texture='tex/layout.ktx2'
uv=[0,0,100,100]
"#;
    let fixture = fixture(
        "",
        &[
            ("enter_war", [0, 0, 100, 100], picture),
            ("enter_victory", [0, 0, 100, 100], picture),
            ("enter_defeat", [0, 0, 100, 100], picture),
            ("enter_plain", [0, 0, 100, 100], picture),
        ],
        r#""war_test.title"='Field'"#,
    )
    .with(
        "profile/front/loading.toml",
        r#"
[[variants]]
zones=[15]
when='war_open'
window='enter_war'
pictures={picture='tex/war.ktx2'}
[[variants]]
zones=[15]
when='won'
window='enter_victory'
pictures={picture='tex/earned.ktx2'}
[[variants]]
zones=[15]
when='lost'
window='enter_defeat'
pictures={picture='tex/lost.ktx2'}
[[variants]]
zones=[15]
window='enter_plain'
"#,
    );
    let fixture = fixture
        .with("tex/war.ktx2", Vec::<u8>::new())
        .with("tex/earned.ktx2", Vec::<u8>::new())
        .with("tex/lost.ktx2", Vec::<u8>::new());
    let phase = |state, last_winner| S::WarState {
        war: 9,
        state,
        zones: vec![15],
        last_winner,
        winner: None,
        seconds: None,
    };
    let zone = |zone| S::ZoneChange {
        zone,
        position: [0.0; 3],
        heading: 0.0,
    };
    let script = [
        (WarPhase::Closing, Some(2)),
        (WarPhase::Closed, Some(1)),
        (WarPhase::Closed, Some(2)),
        (WarPhase::Closed, None),
    ]
    .into_iter()
    .enumerate()
    .fold(WorldScript::new(OWN), |script, (index, (state, winner))| {
        script
            .on_send(
                World::Emote { action: index as u16 },
                [(0, phase(state, winner)), (0, zone(15))],
            )
            .on_send(
                World::Emote {
                    action: 10 + index as u16,
                },
                [(0, zone(14))],
            )
    });
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, |_| {});
    for (index, (name, art)) in [
        ("enter_war", "tex/war.ktx2"),
        ("enter_victory", "tex/earned.ktx2"),
        ("enter_defeat", "tex/lost.ktx2"),
        ("enter_plain", "tex/layout.ktx2"),
    ]
    .into_iter()
    .enumerate()
    {
        request(&mut front, &mut clock, index as u16);
        crate::run_until(&mut front, &mut clock, |f| f.screen() == Screen::Loading);
        let layout::NodeKind::Image { texture, .. } = &node(window(&front, name), "picture").kind else {
            panic!("missing load picture");
        };
        assert_eq!(texture.as_deref(), Some(art));
        crate::run_until(&mut front, &mut clock, |f| f.screen() == Screen::World);
        request(&mut front, &mut clock, 10 + index as u16);
        crate::run_until(&mut front, &mut clock, |f| {
            f.screen() == Screen::World && f.world_player().unwrap().zone == 14
        });
    }
}

#[test]
fn t_wkc_07_marked_player_dot_clears_with_empty_snapshot() {
    use cs_ui::draw::{UiDrawList, UiTexture};

    let fixture = fixture(
        "",
        &[(
            "minimap",
            [450, 200, 650, 400],
            r#"
[[root.children]]
kind='image'
id='Img_MiniMap'
rect=[5,5,195,195]
"#,
        )],
        r#""war_test.zone"='Practice'"#,
    );
    let marks = |player| S::EventMarks {
        war: 5,
        npcs: vec![],
        player,
    };
    let script = WorldScript::new(OWN)
        .at(0, marks(Some(OTHER)))
        .at(
            0,
            crate::target_spawn(
                OTHER,
                cs_client::session::messages::EntityKind::Player,
                4.0,
                0.0,
                1,
                0,
            ),
        )
        .on_send(World::Emote { action: 1 }, [(0, marks(None))]);
    let (mut front, mut clock, _) = movement_session_from(script, &fixture, |content| {
        table(
            content,
            "zones",
            "[[row]]\nid=14\nname='war_test.zone'\nlabel='war_test.zone'\nzone='zones/practice.cszone'\nenvironment='env/practice.csenv'\nminimap='tex/practice.ktx2'",
        );
    });
    let mut zone = crate::linked_zone("practice");
    zone.header.map_min = [-100.0; 2];
    zone.header.map_max = [100.0; 2];
    front.update_hud_zone(14, &zone, [0.0; 3]);
    show(&mut front, "minimap");
    let dot = |front: &mut FrontRuntime| {
        let bounds = node(window(front, "minimap"), "Img_MiniMap")
            .rect
            .map(|v| v as f32);
        let mut draw = UiDrawList::default();
        front.draw_ui(&mut draw);
        draw.quads.into_iter().any(|quad| {
            quad.texture == UiTexture::Solid
                && quad.colour == u32::MAX
                && quad.rect[0] >= bounds[0]
                && quad.rect[1] >= bounds[1]
                && quad.rect[2] <= bounds[2]
                && quad.rect[3] <= bounds[3]
        })
    };
    assert!(dot(&mut front));
    request(&mut front, &mut clock, 1);
    assert!(!dot(&mut front));
}

// WKC-022 and WKC-023: with known objectives a change prints `objective_own` for the player's nation and
// `objective_other` otherwise, in `objective_colour` to the `objective_route` window (here `info`); a change before
// any snapshot prints nothing. `WarCounts` prints `counts_line` with the zone label, the total and each nation's
// count (zero for no row) in `counts_colour` to the information box.
#[test]
fn t_wkc_022_023_objective_and_count_lines_use_their_route_and_colours() {
    let source = fixture(
        r#"
[wkc]
objective_own='war_test.own'
objective_other='war_test.other'
objective_colour=0xff112233
objective_route='info'
counts_line='war_test.counts'
counts_colour=0xff445566
"#,
        &[],
        r#"
"war_test.own"="Held {objective}"
"war_test.other"="Lost {objective}"
"war_test.counts"="{zone}: {total} ({count.1}/{count.2}/{count.3})"
"war_test.objective"="Bridge"
"war_test.zone"="Field"
"#,
    );
    let change = |owner| S::WarObjectiveChange {
        war: 8,
        index: 0,
        owner,
    };
    let script = WorldScript::new(OWN)
        .on_send(World::Emote { action: 1 }, [(0, change(2))])
        .on_send(
            World::Emote { action: 2 },
            [
                (
                    0,
                    S::WarObjectives {
                        war: 8,
                        owners: vec![ObjectiveOwner { index: 0, owner: 0 }],
                    },
                ),
                (0, change(1)),
                (0, change(2)),
                (
                    0,
                    S::WarCounts {
                        war: 8,
                        zone: 14,
                        counts: vec![
                            NationCount {
                                nation: 1,
                                players: 4,
                            },
                            NationCount {
                                nation: 2,
                                players: 3,
                            },
                        ],
                    },
                ),
            ],
        );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |content| {
        table(
            content,
            "zones",
            "[[row]]\nid=14\nname='war_test.zone'\nlabel='war_test.zone'\nzone='zones/practice.cszone'\nenvironment='env/practice.csenv'",
        );
        table(
            content,
            "war_objectives",
            "[[row]]\nid=5\nwar=8\nindex=0\nkind='flag'\nzone=14\npoints=6\nname='war_test.objective'",
        );
    });
    assert_eq!(front.world_player().unwrap().character.summary.nation, 1);
    let lines = |front: &FrontRuntime| -> Vec<(String, u32)> {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .map(|line| (line.text.clone(), line.colour))
            .filter(|(text, _)| text.contains("Bridge") || text.starts_with("Field"))
            .collect()
    };
    request(&mut front, &mut clock, 1);
    assert!(lines(&front).is_empty());
    request(&mut front, &mut clock, 2);
    assert_eq!(
        lines(&front),
        [
            ("Held Bridge".to_owned(), 0xff11_2233),
            ("Lost Bridge".to_owned(), 0xff11_2233),
            ("Field: 7 (4/3/0)".to_owned(), 0xff44_5566),
        ]
    );
    assert!(
        !front
            .hud()
            .unwrap()
            .chat_lines(false)
            .any(|line| line.text.contains("Bridge"))
    );
}
