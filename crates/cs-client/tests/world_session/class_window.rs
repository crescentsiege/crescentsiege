//! T-SKC-09 through the class window, HUD and scripted world port.

use super::*;
use cs_client::{
    hud::Event,
    session::messages::{ClassChangeOfferCode as Offer, ClassChangeResultCode as ResultCode},
};
use cs_world::effects::{
    motion::Motion,
    request::{Destination, EntityJoint},
};

const CLASS: &str = "class_change";

fn class_source(warning: bool) -> MemorySource {
    class_source_with(warning, true)
}

/// The class window's source; without `code_texts` the package defines only `skills.class.offer` of the code texts.
fn class_source_with(warning: bool, code_texts: bool) -> MemorySource {
    let mut source = source("", &[], false, false, true);
    let read = |id| String::from_utf8(source.read(id, 32768).unwrap()).unwrap();
    let registry = read(layout::registry::ASSET_ID)
        // As a release gives it: no placement, so the window centres itself (SKC-080).
        + "[class_change]\nlayout='ui/class-change.cslayout'\n"
        + "[status]\nlayout='ui/class-status.cslayout'\n"
        + "[status_page]\nlayout='ui/class-status-page.cslayout'\n";
    let skills = r#"
class_change_effects = [{nation=1,effect=71}, {nation=0,effect=72}, {nation=2,effect=73}]

[class_window]
ids={message='class_message',accept='confirm_change'}
"#
    .to_owned()
        + &read("profile/skills.toml");
    let mut strings = read("strings/en/skills.toml");
    if code_texts {
        strings += r#"
"skills.class.too_low"="Level too low"
"skills.class.none"="No classes"
"skills.class.not_allowed"="Class change unavailable"
"#;
    }
    strings += r#"
"skills.class.refused"="Class change refused"
"skills.fixture.base_class"="Scout"
"skills.fixture.new_class"="Pathfinder"
"#;
    if warning {
        strings += "\"skills.class.warning\"=\"Changing class is {{permanent}}\"\n";
    }
    let bindings = read(cs_profile::engine::controls::BINDINGS_FILE)
        + "[[bind]]\naction='window:status'\nkeys=['KeyH']\n";
    let class_layout = layout_bytes([
        ("class_message".into(), [5, 50, 220, 70], TEXT),
        ("warning".into(), [5, 78, 220, 98], TEXT),
        ("info".into(), [5, 106, 220, 126], TEXT),
        ("ok".into(), [5, 136, 65, 156], BUTTON),
        ("cancel".into(), [70, 136, 130, 156], BUTTON),
        ("confirm_change".into(), [135, 136, 210, 156], BUTTON),
    ]);
    let mut class_layout = layout::read(class_layout.as_bytes()).unwrap();
    class_layout.root.drag = Some([0, 0, 490, 35]);
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert("profile/skills.toml", skills);
    source.insert("strings/en/skills.toml", strings);
    source.insert(cs_profile::engine::controls::BINDINGS_FILE, bindings);
    source.insert("ui/class-change.cslayout", layout::write(&class_layout).unwrap());
    // The classes table is a creation table the profile keeps, as a release gives it (SKC-080).
    let schema = engine_tables().unwrap();
    let mut classes = TableBuilder::new(schema.get("classes").unwrap());
    for (id, name) in [
        (1_u32, "skills.fixture.base_class"),
        (2, "skills.fixture.new_class"),
    ] {
        assert!(classes.push_row(RowInput::new(()).with("id", id).with("name", name)));
    }
    source.insert(
        "tables/classes.cstbl",
        classes.finish(&NoResolver).unwrap().bytes().to_vec(),
    );
    source.insert(
        "ui/class-status.cslayout",
        layout_bytes([("tab_stats".into(), [5, 10, 90, 35], BUTTON)]),
    );
    source.insert(
        "ui/class-status-page.cslayout",
        layout_bytes([("class_label".into(), [5, 50, 200, 70], TEXT)]),
    );
    source.insert(
        cs_profile::engine::items_ui::FILE,
        "[iwn.status]\ntabs=[{control='tab_stats',window='status_page'}]\nlines=[{control='class_label',text='items.fixture_class'}]",
    );
    source.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip"="Cannot equip"
"items.destroy_confirm"="Destroy this item?"
"items.count.quantity"="Quantity"
"items.fixture_class"="Class {class}"
"#,
    );
    source
}

fn start_class(script: WorldScript, warning: bool) -> (FrontRuntime, FrameLoop, Recording) {
    start_class_from(script, &class_source(warning))
}

fn start_class_from(script: WorldScript, source: &MemorySource) -> (FrontRuntime, FrameLoop, Recording) {
    movement_session_from(script, source, |content| {
        skill_tables(content, "class_change");
    })
}

fn offer(code: Offer, classes: &[u16]) -> ServerMessage {
    ServerMessage::ClassChangeOffer {
        npc: NPC,
        code,
        classes: classes.to_vec(),
    }
}

fn result(code: ResultCode, class: u16) -> ServerMessage {
    ServerMessage::ClassChangeResult { code, class }
}

fn class_visible(front: &FrontRuntime, control: &str) -> bool {
    let binding = front
        .hud()
        .unwrap()
        .skill_control(&front.ui.windows, Window::ClassChange, control);
    binding.is_some_and(|node| tree(front, CLASS).is_visible(node))
}

/// SKC-080: the class window opens centred on the viewport.
fn assert_centred(front: &FrontRuntime) {
    let id = front.ui.windows.named_window(CLASS).unwrap();
    let [left, top, right, bottom] = front.ui.windows.window(id).unwrap().rect();
    let [width, height] = front
        .ui
        .windows
        .viewport()
        .map(|side| i32::try_from(side).unwrap());
    assert!(
        (left + right - width).abs() <= 1,
        "{:?} in {width}",
        [left, right]
    );
    assert!(
        (top + bottom - height).abs() <= 1,
        "{:?} in {height}",
        [top, bottom]
    );
}

fn class_requests(recording: &Recording) -> Vec<ClientMessage> {
    recording
        .messages()
        .into_iter()
        .map(|entry| entry.message)
        .filter(|message| {
            matches!(
                message,
                ClientMessage::ClassChangeQuery { .. }
                    | ClientMessage::ClassChange { .. }
                    | ClientMessage::NpcWindowClose { .. }
            )
        })
        .collect()
}

#[test]
fn t_skc_09_class_offers_buttons_and_results() {
    let query = ClientMessage::ClassChangeQuery { npc: NPC };
    let accept = ClientMessage::ClassChange { npc: NPC, class: 2 };
    let mut script = WorldScript::new(OWN)
        .on_send(inject(100), [(0, menu())])
        .on_send(query.clone(), [(0, offer(Offer::Offer, &[2, 1]))])
        .on_send(inject(104), [(0, offer(Offer::Offer, &[2, 1]))])
        .on_send(inject(108), [(0, offer(Offer::Offer, &[]))])
        .on_send(inject(109), [(0, offer(Offer::Offer, &[2, 1]))])
        .on_send(accept.clone(), [(0, result(ResultCode::Money, 1))]);
    for (trigger, code) in [(101, Offer::TooLow), (102, Offer::None), (103, Offer::NotAllowed)] {
        script = script.on_send(inject(trigger), [(0, offer(code, &[]))]);
    }
    for (trigger, code) in [
        (105, ResultCode::TooLow),
        (106, ResultCode::NotAllowed),
        (107, ResultCode::Refused),
    ] {
        script = script.on_send(inject(trigger), [(0, result(code, 1))]);
    }
    let (mut front, mut clock, recording) = start_class(script, true);
    assert!(!shown(&front, CLASS));
    deliver(&mut front, &mut clock, 100);
    click(&mut front, &mut clock, "npc_menu", "choice");
    clock.run(&mut front);
    assert!(shown(&front, CLASS));
    assert_centred(&front);
    assert_eq!(text(&front, CLASS, "class_message"), "Class offer");
    assert_eq!(text(&front, CLASS, "warning"), "Changing class is {permanent}");
    assert_eq!(text(&front, CLASS, "info"), "Pathfinder");
    for control in ["accept", "cancel", "info", "warning"] {
        assert!(class_visible(&front, control), "{control}");
    }
    assert!(!class_visible(&front, "ok"));
    let window = id(&front, CLASS);
    let rect = front.ui.windows.window(window).unwrap().rect();
    let [width, height] = front.ui.windows.viewport();
    assert!((rect[2] + rect[0] - width as i32).abs() <= 1);
    assert!((rect[3] + rect[1] - height as i32).abs() <= 1);
    let start = CursorPosition {
        x: f64::from(rect[0] + 12),
        y: f64::from(rect[1] + 12),
    };
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        position: start,
        state: ButtonState::Pressed,
        synthetic: false,
    });
    clock.run(&mut front);
    let end = CursorPosition {
        x: start.x + 35.0,
        y: start.y + 20.0,
    };
    front.queue_input(InputEvent::CursorMoved(end));
    clock.run(&mut front);
    front.queue_input(InputEvent::MouseButton {
        button: MouseButton::Left,
        position: end,
        state: ButtonState::Released,
        synthetic: false,
    });
    clock.run(&mut front);
    assert_ne!(front.ui.windows.window(window).unwrap().rect(), rect);
    click(&mut front, &mut clock, CLASS, "cancel");
    assert!(!shown(&front, CLASS));
    assert_eq!(
        class_requests(&recording).as_slice(),
        std::slice::from_ref(&query)
    );

    for (trigger, expected) in [
        (101, "Level too low"),
        (102, "No classes"),
        (103, "Class change unavailable"),
    ] {
        deliver(&mut front, &mut clock, trigger);
        assert!(shown(&front, CLASS));
        assert_eq!(front.ui.windows.window(window).unwrap().rect(), rect);
        assert_eq!(text(&front, CLASS, "class_message"), expected);
        assert!(class_visible(&front, "ok"));
        assert!(class_visible(&front, "warning"));
        for control in ["accept", "cancel", "info"] {
            assert!(!class_visible(&front, control), "{control}");
        }
        click(&mut front, &mut clock, CLASS, "confirm_change");
        assert!(shown(&front, CLASS));
        click(&mut front, &mut clock, CLASS, "ok");
        assert!(!shown(&front, CLASS));
    }
    deliver(&mut front, &mut clock, 104);
    assert_eq!(text(&front, CLASS, "info"), "Pathfinder");
    deliver(&mut front, &mut clock, 108);
    assert_eq!(text(&front, CLASS, "class_message"), "No classes");
    assert!(!class_visible(&front, "info"));
    assert!(!class_visible(&front, "accept"));
    click(&mut front, &mut clock, CLASS, "confirm_change");
    assert_eq!(
        class_requests(&recording).as_slice(),
        std::slice::from_ref(&query)
    );
    deliver(&mut front, &mut clock, 109);
    click(&mut front, &mut clock, CLASS, "confirm_change");
    assert!(!shown(&front, CLASS));
    clock.run(&mut front);
    notice(&front, "Class change refused", ERROR);
    let mut lines = front.hud().unwrap().lines().len();
    for trigger in 105..=107 {
        deliver(&mut front, &mut clock, trigger);
        notice(&front, "Class change refused", ERROR);
        lines += 1;
        assert_eq!(front.hud().unwrap().lines().len(), lines);
    }
    assert_eq!(class_requests(&recording), [query, accept]);
}

/// SKC-080 (Q-2299): a code whose text the package doesn't define opens no window, not an empty one; an offer whose
/// text is defined still opens, and an empty offer list takes the undefined `none` text, so it opens none either.
#[test]
fn skc_080_q_2299_a_code_without_text_opens_no_window() {
    let mut script = WorldScript::new(OWN)
        .on_send(inject(100), [(0, offer(Offer::Offer, &[2]))])
        .on_send(inject(104), [(0, offer(Offer::Offer, &[]))]);
    for (trigger, code) in [(101, Offer::TooLow), (102, Offer::None), (103, Offer::NotAllowed)] {
        script = script.on_send(inject(trigger), [(0, offer(code, &[]))]);
    }
    let (mut front, mut clock, _) = start_class_from(script, &class_source_with(false, false));
    for trigger in [101, 102, 103, 104] {
        deliver(&mut front, &mut clock, trigger);
        assert!(!shown(&front, CLASS), "{trigger}");
    }
    deliver(&mut front, &mut clock, 100);
    assert!(shown(&front, CLASS));
    assert_eq!(text(&front, CLASS, "class_message"), "Class offer");
}

#[test]
fn t_skc_09_broadcast_rebuilds_status_and_plays_nation_effects() {
    let accept = ClientMessage::ClassChange { npc: NPC, class: 2 };
    let script = WorldScript::new(OWN)
        .at(0, entity_spawn(OTHER, EntityKind::Player, [3.0, 0.0, 2.0]))
        .on_send(inject(100), [(0, offer(Offer::Offer, &[2]))])
        .on_send(
            accept,
            [
                (0, points(SkillPointsReason::Class, 5, &[])),
                (0, result(ResultCode::Ok, 2)),
            ],
        )
        .on_send(
            inject(101),
            [(0, ServerMessage::ClassChanged { id: OTHER, class: 2 })],
        )
        .on_send(
            inject(102),
            [(0, ServerMessage::ClassChanged { id: OWN, class: 2 })],
        );
    let (mut front, mut clock, _) = start_class(script, false);
    deliver(&mut front, &mut clock, 100);
    assert!(shown(&front, CLASS));
    assert!(!class_visible(&front, "warning"));
    let lines = front.hud().unwrap().lines().len();
    click(&mut front, &mut clock, CLASS, "confirm_change");
    clock.run(&mut front);
    assert_eq!(front.hud().unwrap().lines().len(), lines);
    assert!(
        !front
            .take_hud_events()
            .iter()
            .any(|event| matches!(event, Event::Effect(_)))
    );
    tap(&mut front, &mut clock, KeyCode::KeyH, None);
    open(&mut front, &mut clock);
    assert_eq!(text(&front, "status_page", "class_label"), "Class Scout");
    assert!(visible(&front, "tab_0"));
    assert!(!visible(&front, "tab_1"));

    for (trigger, entity, effect_id) in [(101, OTHER, 72), (102, OWN, 71)] {
        deliver(&mut front, &mut clock, trigger);
        let endpoint = EntityJoint { entity, joint: -1 };
        let effects: Vec<_> = front
            .take_hud_events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Effect(request) => Some(request),
                _ => None,
            })
            .collect();
        assert!(
            matches!(effects.as_slice(), [request] if request.effect_id == effect_id
            && request.source == Some(endpoint) && request.destination == Destination::Entity(endpoint)
            && matches!(request.motion, Motion::Unspecified))
        );
        assert_eq!(
            front
                .world_entities()
                .unwrap()
                .get(entity)
                .unwrap()
                .player
                .unwrap()
                .class,
            2
        );
        assert_eq!(visible(&front, "tab_1"), entity == OWN);
    }
    assert!(!visible(&front, "tab_0"));
    assert_eq!(text(&front, "skills", "slot_name_0"), "Other");
    assert_eq!(text(&front, "skills", "points_free"), "5");
    assert_eq!(text(&front, "status_page", "class_label"), "Class Pathfinder");
}
