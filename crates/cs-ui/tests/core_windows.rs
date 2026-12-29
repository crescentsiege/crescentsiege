#![allow(clippy::unwrap_used)]

use std::{cell::RefCell, rc::Rc, time::Duration};

use cs_formats::layout::{self, Rect, TextValue, WindowStyle, registry};
use cs_platform::input::{KeyCode, KeyLocation, PhysicalKey, WheelSource, WheelSteps};
use cs_ui::{
    BoxAnswer, CursorShape, ImePurpose, KeyRoute, NodeId, UiBehaviour, UiEvent, UiFrame, UiFrameTime,
    UiOverlay, UiPlatform, UiRuntime,
    cursor::{CursorMode, CursorState},
    draw::{UiBlendFactor, UiDrawList, UiFilter, UiQuad, UiTexture},
    input::{
        ButtonState, CursorPosition, InputEvent, InputSampler, KeyEvent, KeyboardEvent, LogicalKey,
        MouseButton, MouseButtonState, NamedKey, TextEvent, UiInput,
    },
    message_box::{BoxControls, BoxPlacement, BoxRequest, BoxStyle},
    placement::{UiScale, contains},
    tree::{ButtonVisual, MissingControls, UiTree},
    windows::{SavedWindow, WindowId, WindowManager},
};

const PANEL: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
id = "panel"
rect = [10, 10, 130, 110]
drag = [10, 10, 90, 25]
sounds = { open = "sound/open.ogg", close = "sound/close.ogg" }
[[root.children]]
kind = "button"
id = "back"
rect = [10, 30, 40, 60]
[[root.children]]
kind = "button"
id = "front"
rect = [10, 30, 40, 60]
tooltip = { literal = "front tooltip" }
[[root.children]]
kind = "entry"
id = "edit"
rect = [10, 65, 70, 85]
font = { role = "ui", size = 10 }
[[root.children]]
kind = "static"
id = "outside"
rect = [125, 40, 150, 70]
"#;

const BOX_LAYOUT: &str = r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
id = "box"
rect = [30, 50, 230, 150]
[[root.children]]
kind = "text"
id = "message"
rect = [0, 0, 190, 30]
font = { role = "ui", size = 10 }
[[root.children]]
kind = "entry"
id = "entry"
rect = [0, 30, 100, 50]
font = { role = "ui", size = 10 }
[[root.children]]
kind = "button"
id = "ok"
rect = [20, 55, 40, 80]
[[root.children]]
kind = "button"
id = "yes"
rect = [50, 55, 70, 80]
[[root.children]]
kind = "button"
id = "no"
rect = [80, 55, 100, 80]
[[root.children]]
kind = "button"
id = "cancel"
rect = [110, 55, 130, 80]
"#;

fn runtime(registry: &str) -> UiRuntime {
    let registry = registry::read(registry.as_bytes()).unwrap();
    let mut manager = WindowManager::new(registry, [1024, 768], UiScale::default()).unwrap();
    for (id, source) in [("ui/panel.cslayout", PANEL), ("ui/box.cslayout", BOX_LAYOUT)] {
        manager.insert_layout(id.into(), layout::read(source.as_bytes()).unwrap());
    }
    UiRuntime::new(manager, InputSampler::new(Duration::from_millis(250), 5))
}

#[derive(Default)]
struct Platform {
    shapes: Vec<CursorShape>,
    trace: Rc<RefCell<Vec<String>>>,
}

impl UiPlatform for Platform {
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_purpose(&mut self, _: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _: &str) {}
    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.shapes.push(shape);
        self.trace.borrow_mut().push("cursor".into());
    }
}

#[derive(Default)]
struct Controls {
    trace: Rc<RefCell<Vec<String>>>,
    keys: Vec<NodeId>,
    wheels: Vec<(NodeId, [f32; 2])>,
    take_key: bool,
    windows: Vec<(WindowId, std::ops::Range<usize>)>,
}

impl UiBehaviour for Controls {
    fn mouse(&mut self, tree: &mut UiTree, id: NodeId, input: &UiInput, events: &mut Vec<UiEvent>) -> bool {
        self.trace.borrow_mut().push("mouse".into());
        let node = tree.node_mut(id).unwrap();
        if !input.left.press
            || !input
                .cursor
                .is_some_and(|point| contains(node.hit.unwrap_or(node.rect), point))
        {
            return false;
        }
        if node.control_id == "edit" {
            tree.focus_entry(Some(id));
        } else {
            node.button_visual = ButtonVisual::Pressed;
            events.push(UiEvent::Click { node: id });
        }
        true
    }

    fn key(
        &mut self,
        tree: &mut UiTree,
        _: &KeyboardEvent,
        _: &mut dyn UiPlatform,
        _: &mut Vec<UiEvent>,
    ) -> bool {
        self.trace.borrow_mut().push("key".into());
        self.keys.extend(tree.root());
        self.take_key
    }

    fn wheel(&mut self, tree: &mut UiTree, wheel: [f32; 2], _: &mut Vec<UiEvent>) {
        self.wheels.push((tree.root().unwrap(), wheel));
    }

    fn tick(&mut self, _: &mut UiTree, _: f64, _: &mut Vec<UiEvent>) {
        self.trace.borrow_mut().push("tick".into());
    }

    fn draw_tree(&mut self, tree: &UiTree, list: &mut UiDrawList) {
        let root = tree.node(tree.root().unwrap()).unwrap();
        list.quads.push(drawn(&root.control_id));
    }

    fn window_drawn(&mut self, window: WindowId, quads: std::ops::Range<usize>) {
        self.windows.push((window, quads));
    }

    fn draw_overlay(&mut self, overlay: UiOverlay, _: &WindowManager, list: &mut UiDrawList) {
        let asset = match overlay {
            UiOverlay::DraggedItem => "hand",
            UiOverlay::WorldTooltips => "world tips",
            UiOverlay::ScreenTooltip => "screen tip",
        };
        list.quads.push(drawn(asset));
    }
}

fn drawn(asset: &str) -> UiQuad {
    UiQuad {
        texture: UiTexture::Asset(asset.into()),
        rect: [0.0; 4],
        uv: [0.0; 4],
        colour: u32::MAX,
        filter: UiFilter::Point,
    }
}

fn point(x: i32, y: i32) -> CursorPosition {
    CursorPosition {
        x: f64::from(x),
        y: f64::from(y),
    }
}

fn pressed(x: i32, y: i32) -> UiInput {
    UiInput {
        cursor: Some(point(x, y)),
        left: MouseButtonState {
            press: true,
            held: true,
            ..MouseButtonState::default()
        },
        ..UiInput::default()
    }
}

fn released(x: i32, y: i32) -> UiInput {
    UiInput {
        cursor: Some(point(x, y)),
        left: MouseButtonState {
            release: true,
            ..MouseButtonState::default()
        },
        ..UiInput::default()
    }
}

fn held(x: i32, y: i32) -> UiInput {
    UiInput {
        cursor: Some(point(x, y)),
        left: MouseButtonState {
            held: true,
            ..MouseButtonState::default()
        },
        ..UiInput::default()
    }
}

fn key(key: NamedKey) -> KeyboardEvent {
    let physical = match key {
        NamedKey::Enter => KeyCode::Enter,
        NamedKey::Escape => KeyCode::Escape,
        _ => KeyCode::Backspace,
    };
    KeyboardEvent::Key(KeyEvent {
        physical: PhysicalKey::Code(physical),
        logical: LogicalKey::Named(key),
        location: KeyLocation::Standard,
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    })
}

fn run(ui: &mut UiRuntime, controls: &mut Controls, input: UiInput) -> UiFrame {
    ui.frame_sampled(
        input,
        Duration::from_millis(16),
        &mut Platform::default(),
        controls,
    )
}

fn visible(ui: &UiRuntime) -> Vec<WindowId> {
    ui.windows.visible().map(|(id, _)| id).collect()
}

fn node(ui: &UiRuntime, window: WindowId, name: &str) -> NodeId {
    ui.windows.window(window).unwrap().tree.find([name]).unwrap()
}

#[test] // T-UIS-01 (UIS-027, LAY-040): behaviour that only shows copies can copy an ordinary registry entry.
fn t_uis_01_copies_of_ordinary_registry_windows() {
    let mut ui = runtime("[entry]\nlayout = \"ui/panel.cslayout\"\n");
    assert!(ui.windows.instantiate("entry", 0).is_none());
    assert!(ui.windows.instantiate_copy("missing", 0).is_none());
    let a = ui.windows.instantiate_copy("entry", 0).unwrap();
    let b = ui.windows.instantiate_copy("entry", 0).unwrap();
    assert_ne!(a, b);
    assert!(visible(&ui).is_empty());
    ui.windows.move_to(b, [300, 200]);
    assert!(ui.windows.show(a, true));
    assert!(ui.windows.show(b, true));
    assert_eq!(visible(&ui).len(), 2);
    assert_ne!(
        ui.windows.window(a).unwrap().rect(),
        ui.windows.window(b).unwrap().rect()
    );
    assert_ne!(node(&ui, a, "front"), node(&ui, b, "front"));
    let ordinary = ui.windows.create("entry", 0).unwrap();
    assert!(![a, b].contains(&ordinary));
    assert!(ui.windows.drop_window(a));
    assert_eq!(visible(&ui), [b]);
}

#[test] // T-UIS-01: z order, unclipped child hit tests, tooltip, exclusive bounds and drag.
fn t_uis_01_window_focus_drag_and_child_order() {
    let mut ui = runtime(
        r#"
[a]
layout = "ui/panel.cslayout"
[b]
layout = "ui/panel.cslayout"
[pin]
layout = "ui/panel.cslayout"
styles = ["always_on_top", "never_focus"]
"#,
    );
    let a = ui.windows.create("a", 0).unwrap();
    let b = ui.windows.create("b", 0).unwrap();
    let pin = ui.windows.create("pin", 0).unwrap();
    ui.windows.move_to(b, [200, 200]);
    ui.windows.move_to(pin, [500, 500]);
    for id in [a, b, pin] {
        assert!(ui.windows.show(id, id != a));
    }
    assert_eq!(visible(&ui), [pin, b, a]);
    assert_eq!(ui.windows.focused(), Some(b));

    let mut controls = Controls::default();
    let front = node(&ui, a, "front");
    let frame = run(&mut ui, &mut controls, pressed(49, 69));
    assert_eq!(
        frame.events,
        [
            UiEvent::PlaySound {
                asset: "sound/open.ogg".into()
            },
            UiEvent::Click { node: front },
        ]
    );
    assert!(frame.mouse_used);
    assert_eq!(visible(&ui), [pin, a, b]);
    assert_eq!(ui.windows.focused(), Some(a));
    assert_eq!(
        ui.windows.tooltip().unwrap().text,
        TextValue::Literal("front tooltip".into())
    );
    let outside = node(&ui, a, "outside");
    assert_eq!(
        run(&mut ui, &mut controls, pressed(150, 65)).events,
        [UiEvent::Click { node: outside }]
    );

    // Right and bottom drag edges are excluded. The left and top edges are included.
    for [x, y] in [[90, 13], [15, 25]] {
        run(&mut ui, &mut controls, pressed(x, y));
        run(&mut ui, &mut controls, held(x + 50, y + 10));
        assert_eq!(ui.windows.window(a).unwrap().rect(), [10, 10, 130, 110]);
        run(&mut ui, &mut controls, released(x, y));
    }
    run(&mut ui, &mut controls, pressed(10, 10));
    run(&mut ui, &mut controls, held(-40, -20));
    run(&mut ui, &mut controls, released(-41, -21));
    run(&mut ui, &mut controls, held(7, 5));
    assert_eq!(ui.windows.window(a).unwrap().rect(), [-40, -20, 80, 80]);
    let window = ui.windows.window(a).unwrap();
    assert_eq!(window.tree.node(front).unwrap().rect, [-30, 10, 0, 40]);

    run(&mut ui, &mut controls, pressed(610, 510));
    assert_eq!(ui.windows.focused(), Some(a));
}

#[test] // T-UIS-01: hide/dock interactions, saved state, and independent template copies.
fn t_uis_023_window_styles_apply_on_open_refocus_and_hide_all() {
    let mut ui = runtime(
        r#"
[left_a]
layout = "ui/panel.cslayout"
styles = ["dock_left"]
save_position = true
[left_b]
layout = "ui/panel.cslayout"
styles = ["dock_left"]
[right_a]
layout = "ui/panel.cslayout"
styles = ["dock_right", "keep_on_hide_all"]
[right_b]
layout = "ui/panel.cslayout"
styles = ["dock_right", "keep_on_hide_all"]
[movement]
layout = "ui/panel.cslayout"
styles = ["hide_on_move"]
[blocking]
styles = ["hides_others"]
[copy]
layout = "ui/panel.cslayout"
template = true
"#,
    );
    let left_a = ui.windows.create("left_a", 0).unwrap();
    let left_b = ui.windows.create("left_b", 0).unwrap();
    let right_a = ui.windows.create("right_a", 0).unwrap();
    let right_b = ui.windows.create("right_b", 0).unwrap();
    let moving = ui.windows.create("movement", 0).unwrap();
    let blocking = ui.windows.create("blocking", 0).unwrap();
    let front = node(&ui, left_a, "front");
    let back = node(&ui, left_a, "back");
    let edit = node(&ui, left_a, "edit");
    ui.windows.show(left_a, true);
    let tree = &mut ui.windows.window_mut(left_a).unwrap().tree;
    tree.node_mut(front).unwrap().button_visual = ButtonVisual::Pressed;
    tree.node_mut(back).unwrap().button_visual = ButtonVisual::Blinking;
    tree.focus_entry(Some(edit));
    assert_eq!(tree.focused_entry(), Some(edit));
    ui.windows.show(left_b, false);
    let tree = &ui.windows.window(left_a).unwrap().tree;
    assert_eq!(tree.focused_entry(), None);
    assert_eq!(tree.node(front).unwrap().button_visual, ButtonVisual::Normal);
    assert_eq!(tree.node(back).unwrap().button_visual, ButtonVisual::Blinking);
    assert_eq!(
        ui.windows.drain_events().collect::<Vec<_>>(),
        [
            UiEvent::PlaySound {
                asset: "sound/close.ogg".into()
            },
            UiEvent::PlaySound {
                asset: "sound/open.ogg".into()
            },
        ]
    );

    for id in [right_a, right_b, moving] {
        ui.windows.show(id, true);
    }
    assert_eq!(visible(&ui), [moving, right_b, right_a, left_b]);
    ui.windows.player_moved();
    assert_eq!(visible(&ui), [left_b, right_b, right_a]);
    assert_eq!(ui.windows.focused(), Some(left_b));
    assert!(ui.windows.create("copy", 0).is_none());
    let copy_a = ui.windows.instantiate("copy", 0).unwrap();
    let copy_b = ui.windows.instantiate("copy", 0).unwrap();
    let a_edit = node(&ui, copy_a, "edit");
    let b_edit = node(&ui, copy_b, "edit");
    assert_ne!(a_edit, b_edit);
    ui.windows
        .window_mut(copy_a)
        .unwrap()
        .tree
        .node_mut(a_edit)
        .unwrap()
        .text = Some("individual".into());
    assert!(
        ui.windows
            .window(copy_b)
            .unwrap()
            .tree
            .node(b_edit)
            .unwrap()
            .text
            .is_none()
    );
    ui.windows.move_to(copy_a, [220, 10]);
    assert_ne!(
        ui.windows.window(copy_a).unwrap().rect(),
        ui.windows.window(copy_b).unwrap().rect()
    );
    ui.windows.show(copy_a, true);
    ui.windows.show(copy_b, true);
    ui.windows.show(blocking, true);
    assert_eq!(visible(&ui), [blocking, right_b, right_a]);
    ui.windows.show(copy_b, true);
    assert_eq!(visible(&ui), [copy_b, right_b, right_a]);
    ui.windows.hide_all();
    assert!(visible(&ui).is_empty());
    assert_eq!(ui.windows.focused(), None);
    assert!(ui.windows.drop_window(copy_a));
    assert!(ui.windows.window(copy_a).is_none());

    let saved = SavedWindow {
        x: -55,
        y: 761,
        w: 2000,
        h: 60,
        visible: true,
        locked: true,
    };
    assert!(ui.windows.restore(left_a, saved));
    assert_eq!(ui.windows.window(left_a).unwrap().rect(), [0, 708, 1024, 768]);
    assert_eq!(
        ui.windows.saved_windows().collect::<Vec<_>>(),
        [(
            "left_a",
            SavedWindow {
                x: 0,
                y: 708,
                w: 1024,
                ..saved
            }
        ),]
    );
    let mut controls = Controls::default();
    run(&mut ui, &mut controls, pressed(1, 709));
    run(&mut ui, &mut controls, held(50, 720));
    assert_eq!(ui.windows.window(left_a).unwrap().rect(), [0, 708, 1024, 768]);
}

#[test] // UIS-020, UIS-021, UIS-050: mouse confinement, attached popup and key/wheel targets.
fn t_uis_01_exclusive_popup_routes_input() {
    let mut ui = runtime(
        r#"
[owner]
layout = "ui/panel.cslayout"
styles = ["exclusive_mouse"]
[lower]
layout = "ui/panel.cslayout"
[popup]
layout = "ui/panel.cslayout"
"#,
    );
    let lower = ui.windows.create("lower", 0).unwrap();
    let owner = ui.windows.create("owner", 0).unwrap();
    let popup = ui.windows.create("popup", 0).unwrap();
    ui.windows.move_to(owner, [200, 200]);
    ui.windows.move_to(popup, [400, 400]);
    ui.windows.show(lower, true);
    ui.windows.show(popup, true);
    ui.windows.show(owner, true);
    assert!(ui.windows.attach_popup(owner, Some(popup)));
    assert!(!ui.windows.attach_popup(popup, Some(owner)));
    let mut controls = Controls {
        take_key: true,
        ..Controls::default()
    };
    let mut input = pressed(30, 50);
    input.keyboard.push(key(NamedKey::Backspace));
    input.wheel = [3.0, -2.0];
    let frame = run(&mut ui, &mut controls, input);
    let root = ui.windows.window(popup).unwrap().tree.root().unwrap();
    assert_eq!(controls.keys, [root]);
    assert_eq!(controls.wheels, [(root, [3.0, -2.0])]);
    assert!(frame.mouse_used);
    assert!(frame.unhandled_keyboard.is_empty());
    assert_eq!(frame.camera_wheel, [0.0; 2]);
    assert!(run(&mut ui, &mut controls, pressed(220, 240)).mouse_used);
    let front = node(&ui, popup, "front");
    assert_eq!(
        run(&mut ui, &mut controls, pressed(430, 440)).events,
        [UiEvent::Click { node: front }]
    );

    ui.windows.hide(popup);
    ui.windows.focus(owner);
    let front = node(&ui, owner, "front");
    let frame = run(&mut ui, &mut controls, pressed(220, 240));
    assert!(frame.events.contains(&UiEvent::Click { node: front }));
}

#[test] // UIS-025: proportional speed, minimum step, target snap and outgoing speed.
fn window_slides_advance_and_reverse() {
    let mut ui = runtime(
        r#"
[slide]
layout = "ui/panel.cslayout"
slide = { from = "left", speed = 120, speed_out = 240, min_step = 5 }
"#,
    );
    let id = ui.windows.create("slide", 0).unwrap();
    let rect = |ui: &UiRuntime| ui.windows.window(id).unwrap().rect();
    let step = |ui: &mut UiRuntime, millis| {
        ui.frame_sampled(
            UiInput::default(),
            Duration::from_millis(millis),
            &mut Platform::default(),
            &mut (),
        );
    };
    ui.windows.show(id, true);
    assert_eq!(rect(&ui), [-120, 10, 0, 110]);
    step(&mut ui, 500);
    assert_eq!(rect(&ui), [-55, 10, 65, 110]);
    step(&mut ui, 1);
    assert_eq!(rect(&ui), [-50, 10, 70, 110]);
    step(&mut ui, 1000);
    assert_eq!(rect(&ui), [10, 10, 130, 110]);
    ui.windows.hide(id);
    step(&mut ui, 250);
    assert_eq!(rect(&ui), [-55, 10, 65, 110]);
    ui.resize([1920, 1080], UiScale::resolve(Some(2.0), 1.0));
    assert_eq!(rect(&ui), [-110, 20, 130, 220]);
    ui.windows.show(id, true);
    assert_eq!(rect(&ui), [-110, 20, 130, 220]);
    step(&mut ui, 2000);
    assert_eq!(rect(&ui), [20, 20, 260, 220]);
    ui.windows.hide(id);
    step(&mut ui, 1000);
    assert!(visible(&ui).is_empty());
    assert_eq!(rect(&ui), [20, 20, 260, 220]);
}

const BOX_REGISTRY: &str = r#"
[background]
layout = "ui/panel.cslayout"
[foreground]
layout = "ui/panel.cslayout"
[message_box]
layout = "ui/box.cslayout"
place = "file"
"#;

fn post(ui: &mut UiRuntime, role: &str, text: &str, style: BoxStyle, prompt: bool, ignore_keys: bool) {
    ui.messages.post(
        &ui.windows,
        0,
        BoxRequest {
            role: role.into(),
            text: text.into(),
            style,
            prompt,
            ignore_keys,
            ..BoxRequest::default()
        },
        BoxControls::default(),
    );
}

#[test] // T-UIS-03 (UIS-051, UIS-052)
fn t_uis_03_messages_reuse_by_text_and_answer_per_style() {
    let mut ui = runtime(BOX_REGISTRY);
    post(&mut ui, "old", "same text", BoxStyle::Ok, false, false);
    let old = ui.messages.focused().unwrap().tree.root();
    post(&mut ui, "wait", "different text", BoxStyle::None, false, false);
    post(&mut ui, "new", "same text", BoxStyle::YesNo, true, false);
    let message = ui.messages.focused().unwrap();
    assert_eq!(ui.messages.visible().count(), 2);
    assert_eq!(message.tree.root(), old);
    assert_eq!(
        message.tree.node(old.unwrap()).unwrap().rect,
        [412, 334, 612, 434]
    );
    let entry = message.tree.find(["entry"]).unwrap();
    let entry_node = message.tree.node(entry).unwrap();
    let layout::NodeKind::Entry(options) = &entry_node.kind else {
        unreachable!()
    };
    assert_eq!(options.max_bytes, 32);
    assert!(!options.multi_line);
    assert_eq!(message.tree.focused_entry(), Some(entry));

    let mut controls = Controls::default();
    let text = format!("{}e\u{301}b", "a".repeat(30));
    let frame = run(
        &mut ui,
        &mut controls,
        UiInput {
            keyboard: vec![KeyboardEvent::Text(TextEvent::Chars(text)), key(NamedKey::Enter)],
            ..UiInput::default()
        },
    );
    assert_eq!(
        frame.events,
        [UiEvent::BoxAnswered {
            role: "new".into(),
            answer: BoxAnswer::Yes,
            text: Some("a".repeat(30))
        }]
    );
    assert!(frame.unhandled_keyboard.is_empty());
    assert_eq!(ui.messages.focused().unwrap().request().role, "wait");
    assert_eq!(
        run(
            &mut ui,
            &mut controls,
            UiInput {
                keyboard: vec![key(NamedKey::Enter)],
                ..UiInput::default()
            }
        )
        .unhandled_keyboard
        .len(),
        1
    );

    for (style, named, expected) in [
        (BoxStyle::Ok, NamedKey::Enter, BoxAnswer::Ok),
        (BoxStyle::Ok, NamedKey::Escape, BoxAnswer::Ok),
        (BoxStyle::YesNo, NamedKey::Escape, BoxAnswer::No),
        (BoxStyle::Cancel, NamedKey::Enter, BoxAnswer::Cancel),
        (BoxStyle::Cancel, NamedKey::Escape, BoxAnswer::Cancel),
    ] {
        post(&mut ui, "action", "choose", style, false, false);
        let frame = run(
            &mut ui,
            &mut controls,
            UiInput {
                keyboard: vec![key(named)],
                ..UiInput::default()
            },
        );
        assert_eq!(
            frame.events,
            [UiEvent::BoxAnswered {
                role: "action".into(),
                answer: expected,
                text: None
            }]
        );
    }
    post(&mut ui, "ignore", "choose", BoxStyle::Ok, false, true);
    let frame = run(
        &mut ui,
        &mut controls,
        UiInput {
            keyboard: vec![key(NamedKey::Enter), key(NamedKey::Escape)],
            ..UiInput::default()
        },
    );
    assert!(frame.events.is_empty());
    assert_eq!(frame.unhandled_keyboard.len(), 2);
    assert!(ui.messages.hide("choose"));
    assert!(!ui.messages.hide("choose"));
}

// IWN-088 (Q-2021): a window's own box is centred on that window when posted and again after the window moves, and
// leaves its entry as the layout authors it; the shared box keeps UIS-051's screen centre and hides that entry.
#[test]
fn iwn_088_q2021_window_box_centres_on_its_window_follows_it_and_keeps_the_entry() {
    let mut ui = runtime(BOX_REGISTRY);
    let panel = ui.windows.create("foreground", 0).unwrap();
    assert!(ui.windows.show(panel, true));
    let request = |text: &str| BoxRequest {
        role: "confirm".into(),
        text: text.into(),
        style: BoxStyle::YesNo,
        ..BoxRequest::default()
    };
    ui.messages
        .post(&ui.windows, 0, request("shared"), BoxControls::default());
    ui.messages.post_placed(
        &ui.windows,
        0,
        request("own"),
        BoxControls::default(),
        BoxPlacement::Window(panel),
    );
    let posted = |ui: &UiRuntime, text: &str| -> ([i32; 4], bool, BoxPlacement) {
        let message = ui
            .messages
            .visible()
            .find(|message| message.request().text == text)
            .unwrap();
        let tree = &message.tree;
        let rect = tree.node(tree.root().unwrap()).unwrap().rect;
        (
            rect,
            tree.is_visible(tree.find(["entry"]).unwrap()),
            message.placement(),
        )
    };
    let centred_on_panel = |ui: &UiRuntime| {
        let [l, t, r, b] = ui.windows.window(panel).unwrap().rect();
        // The box is 200 x 100 px.
        let [x, y] = [l + (r - l - 200).div_euclid(2), t + (b - t - 100).div_euclid(2)];
        [x, y, x + 200, y + 100]
    };
    assert_eq!(
        posted(&ui, "shared"),
        ([412, 334, 612, 434], false, BoxPlacement::Screen)
    );
    let (rect, entry, placement) = posted(&ui, "own");
    assert_eq!(placement, BoxPlacement::Window(panel));
    assert_eq!(rect, centred_on_panel(&ui));
    assert_ne!(rect, [412, 334, 612, 434]);
    assert!(entry, "the own box leaves the authored entry shown");

    ui.windows.move_to(panel, [300, 200]);
    run(&mut ui, &mut Controls::default(), UiInput::default());
    assert_eq!(posted(&ui, "own").0, centred_on_panel(&ui));
    assert_eq!(posted(&ui, "own").0, [260, 200, 460, 300]);
    assert_eq!(
        posted(&ui, "shared").0,
        [412, 334, 612, 434],
        "the shared box stays"
    );

    // Reposting the text as a shared box brings back UIS-051's placement and entry.
    ui.messages
        .post(&ui.windows, 0, request("own"), BoxControls::default());
    assert_eq!(
        posted(&ui, "own"),
        ([412, 334, 612, 434], false, BoxPlacement::Screen)
    );
}

#[test] // T-UIS-03: content and button routing through non-default paths.
fn t_uis_03_box_roles_replace_placeholders_and_limit_buttons() {
    let mut ui = runtime(BOX_REGISTRY);
    let layout = BOX_LAYOUT
        .replace(
            "id = \"message\"",
            "id = \"body\"
text = { literal = \"Placeholder body\" }",
        )
        .replace(
            "id = \"entry\"",
            "id = \"answer\"
text = { literal = \"Placeholder entry\" }",
        )
        .replace("id = \"ok\"", "id = \"accept\"");
    let layout = format!(
        "{layout}
[[root.children]]
kind = 'text'
id = 'heading'
rect = [0, 0, 30, 10]
font = {{ role = 'ui', size = 10 }}
text = {{ literal = 'Placeholder title' }}"
    );
    ui.windows
        .insert_layout("ui/box.cslayout".into(), layout::read(layout.as_bytes()).unwrap());
    let paths = BoxControls {
        message: "body",
        title: "heading",
        entry: "answer",
        ok: "accept",
        ..BoxControls::default()
    };
    let mut controls = Controls::default();
    for (style, title, prompt, shown, answer) in [
        (
            BoxStyle::Ok,
            Some("Greeting"),
            false,
            &["accept"][..],
            Some(("accept", BoxAnswer::Ok)),
        ),
        (
            BoxStyle::YesNo,
            None,
            true,
            &["yes", "no"],
            Some(("yes", BoxAnswer::Yes)),
        ),
        (
            BoxStyle::YesNo,
            Some(""),
            false,
            &["yes", "no"],
            Some(("no", BoxAnswer::No)),
        ),
        (
            BoxStyle::Cancel,
            None,
            false,
            &["cancel"],
            Some(("cancel", BoxAnswer::Cancel)),
        ),
        (BoxStyle::None, None, false, &[], None),
    ] {
        ui.messages.post(
            &ui.windows,
            0,
            BoxRequest {
                text: "Posted message".into(),
                title: title.map(str::to_owned),
                style,
                prompt,
                ..BoxRequest::default()
            },
            paths,
        );
        let message = ui.messages.focused().unwrap();
        let tree = &message.tree;
        let get = |id| tree.node(tree.find([id]).unwrap()).unwrap();
        assert_eq!(get("body").text.as_deref(), Some("Posted message"));
        assert_eq!(get("heading").text.as_deref(), Some(title.unwrap_or_default()));
        assert_eq!(get("answer").hidden, !prompt);
        assert_eq!(message.prompt_text(), prompt.then_some(""));
        for button in ["accept", "yes", "no", "cancel"] {
            assert_eq!(get(button).hidden, !shown.contains(&button));
        }
        if let Some((button, expected)) = answer {
            let [l, t, r, b] = get(button).rect;
            let (x, y) = ((l + r) / 2, (t + b) / 2);
            run(&mut ui, &mut controls, pressed(x, y));
            assert_eq!(
                run(&mut ui, &mut controls, released(x, y)).events,
                [UiEvent::BoxAnswered {
                    role: String::new(),
                    text: prompt.then(String::new),
                    answer: expected
                }]
            );
            assert!(ui.messages.focused().is_none());
        }
    }
    // Repost the same text twice and open a fresh prompt on the reused layout.
    let root = ui.messages.focused().unwrap().tree.root();
    for _ in 0..2 {
        ui.messages.post(
            &ui.windows,
            0,
            BoxRequest {
                text: "Posted message".into(),
                style: BoxStyle::Ok,
                prompt: true,
                ..BoxRequest::default()
            },
            paths,
        );
        let message = ui.messages.focused_mut().unwrap();
        assert_eq!(message.tree.root(), root);
        assert_eq!(message.prompt_text(), Some(""));
        message.set_prompt_text("old input");
    }
}

#[test] // T-UIS-03: visible-box priority, modal pass-through, chat bypass and focused wheel.
fn t_uis_03_boxes_route_pointer_and_keys() {
    let mut ui = runtime(BOX_REGISTRY);
    let background = ui.windows.create("background", 0).unwrap();
    ui.windows.show(background, true);
    let front = node(&ui, background, "front");
    post(&mut ui, "older", "older question", BoxStyle::YesNo, false, false);
    post(&mut ui, "newer", "newer question", BoxStyle::Ok, false, false);
    let mut controls = Controls::default();

    assert_eq!(
        run(&mut ui, &mut controls, pressed(30, 50)).events,
        [UiEvent::Click { node: front }]
    );
    ui.messages.modal = true;
    let frame = run(&mut ui, &mut controls, pressed(30, 50));
    assert!(frame.mouse_used);
    assert!(frame.events.is_empty());
    ui.messages.modal = false;

    // A blank spot in the front box shields the older box's button.
    assert!(run(&mut ui, &mut controls, pressed(465, 400)).mouse_used);
    assert!(run(&mut ui, &mut controls, released(465, 400)).events.is_empty());
    assert_eq!(ui.messages.visible().count(), 2);
    ui.messages.hide("newer question");
    run(&mut ui, &mut controls, pressed(465, 400));
    let frame = run(&mut ui, &mut controls, released(465, 400));
    assert_eq!(
        frame.events,
        [UiEvent::BoxAnswered {
            role: "older".into(),
            answer: BoxAnswer::Yes,
            text: None
        }]
    );
    assert!(frame.mouse_used);
    post(&mut ui, "newer", "newer question", BoxStyle::Ok, false, false);
    let most_recent = ui.messages.focused().unwrap().tree.root().unwrap();
    ui.chat_entry_focused = true;
    controls.take_key = true;
    let frame = run(
        &mut ui,
        &mut controls,
        UiInput {
            keyboard: vec![key(NamedKey::Enter)],
            wheel: [0.0, 2.0],
            ..UiInput::default()
        },
    );
    assert!(frame.events.is_empty());
    assert_eq!(
        controls.keys,
        [ui.windows.window(background).unwrap().tree.root().unwrap()]
    );
    assert_eq!(controls.wheels, [(most_recent, [0.0, 2.0])]);
    assert_eq!(ui.messages.visible().count(), 1);
    ui.messages.clear();
    ui.windows.hide(background);
    assert_eq!(
        run(
            &mut ui,
            &mut controls,
            UiInput {
                wheel: [1.0, -1.0],
                ..UiInput::default()
            }
        )
        .camera_wheel,
        [1.0, -1.0]
    );
}

/// The centre of a box control, in screen pixels.
fn box_centre(ui: &UiRuntime, name: &str) -> (i32, i32) {
    let tree = &ui.messages.focused().unwrap().tree;
    let [l, t, r, b] = tree.node(tree.find([name]).unwrap()).unwrap().rect;
    ((l + r) / 2, (t + b) / 2)
}

/// The centre of a window control, in screen pixels.
fn window_centre(ui: &UiRuntime, window: WindowId, name: &str) -> (i32, i32) {
    let tree = &ui.windows.window(window).unwrap().tree;
    let [l, t, r, b] = tree.node(tree.find([name]).unwrap()).unwrap().rect;
    ((l + r) / 2, (t + b) / 2)
}

// UIS-050, UIS-050A (Q-2529): a box posted with its entry focused takes the text focus from every other focused
// entry, a command entry and another window's entry alike, so what is typed goes into the box. A click on the
// command entry gives that entry the keys again (UIS-050's exception); a click back on the box's entry takes them
// back. Once the box is answered no entry has the focus until one is clicked. A box without an entry leaves a
// focused command entry its keys, and while boxes take no keys a box's entry takes no focus.
#[test]
fn uis_050a_a_box_entry_takes_the_keys_from_a_command_entry_and_does_not_give_them_back() {
    let mut ui = runtime(BOX_REGISTRY);
    let mut controls = Controls::default();
    let other = ui.windows.create("foreground", 0).unwrap();
    ui.windows.show(other, true);
    let prompt = ui.windows.create("background", 0).unwrap();
    ui.windows.show(prompt, true);
    ui.windows.focus(prompt);
    ui.windows.prioritise_entry(prompt);
    let edit = node(&ui, prompt, "edit");
    let other_edit = node(&ui, other, "edit");
    let focused = |ui: &UiRuntime| ui.windows.window(prompt).unwrap().tree.focused_entry();
    let other_focused = |ui: &UiRuntime| ui.windows.window(other).unwrap().tree.focused_entry();
    ui.windows
        .window_mut(other)
        .unwrap()
        .tree
        .focus_entry(Some(other_edit));
    ui.windows
        .window_mut(prompt)
        .unwrap()
        .tree
        .focus_entry(Some(edit));
    assert!(ui.typing_chat_or_command());

    post(&mut ui, "charge", "Enter a charge", BoxStyle::Ok, true, false);
    let frame = keys(&mut ui, &mut controls, vec![typed("abc")]);
    assert_eq!(frame.key_routes, [KeyRoute::Ui]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("abc"));
    assert_eq!(focused(&ui), None, "the command entry gave up the text focus");
    assert_eq!(other_focused(&ui), None, "so did the other window's entry");
    assert!(!ui.typing_chat_or_command());

    // A click on the command entry: it has the keys while it is focused.
    let (x, y) = window_centre(&ui, prompt, "edit");
    run(&mut ui, &mut controls, pressed(x, y));
    run(&mut ui, &mut controls, released(x, y));
    assert_eq!(focused(&ui), Some(edit));
    assert!(ui.typing_chat_or_command());
    assert_eq!(
        ui.messages.focused().unwrap().tree.focused_entry(),
        None,
        "Q-2532: the box's entry gave the focus up"
    );
    keys(&mut ui, &mut controls, vec![typed("x")]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("abc"));

    // A click back on the box's entry: the box has them again.
    let (x, y) = box_centre(&ui, "entry");
    run(&mut ui, &mut controls, pressed(x, y));
    run(&mut ui, &mut controls, released(x, y));
    assert_eq!(focused(&ui), None);
    keys(&mut ui, &mut controls, vec![typed("d")]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("abcd"));

    // Answering the box gives the focus back to nobody, whatever is typed, until the entry is clicked.
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Enter)]).events,
        [answered("charge", BoxAnswer::Ok, Some("abcd"))]
    );
    assert_eq!(focused(&ui), None);
    assert!(!ui.typing_chat_or_command());
    keys(&mut ui, &mut controls, vec![typed("e")]);
    assert_eq!((focused(&ui), other_focused(&ui)), (None, None));
    assert!(!ui.typing_chat_or_command());
    let (x, y) = window_centre(&ui, prompt, "edit");
    run(&mut ui, &mut controls, pressed(x, y));
    run(&mut ui, &mut controls, released(x, y));
    assert_eq!(focused(&ui), Some(edit));
    assert!(ui.typing_chat_or_command());

    // A box without an entry takes nothing from it, before or after it is answered.
    post(&mut ui, "plain", "Report filed", BoxStyle::Ok, false, false);
    keys(&mut ui, &mut controls, vec![typed("y")]);
    assert_eq!(focused(&ui), Some(edit));
    assert!(ui.typing_chat_or_command(), "the command entry has the keys");
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Escape)]).events,
        [answered("plain", BoxAnswer::Ok, None)]
    );
    assert_eq!(focused(&ui), Some(edit));
    assert!(ui.typing_chat_or_command());

    // While boxes take no keys, a box's entry takes no focus.
    ui.box_keys_enabled = false;
    post(&mut ui, "muted", "Enter a name", BoxStyle::Ok, true, false);
    keys(&mut ui, &mut controls, vec![typed("z")]);
    assert_eq!(focused(&ui), Some(edit));
    assert!(ui.typing_chat_or_command());
}

/// A character key as a keyboard sends it: the press, then its text.
fn typed_key(code: KeyCode, text: &str) -> [KeyboardEvent; 2] {
    [
        KeyboardEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Character(text.into()),
            location: KeyLocation::Standard,
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        }),
        typed(text),
    ]
}

// UIS-050, UIS-050A (Q-2532): typing goes to the entry with the text focus, in whatever window it is, also while a
// box is shown. With no entry focused, a letter goes to a box without an entry and, untaken, on to the bindings. A
// click into another window's entry beside that box gives the entry the characters and the editing keys, none of
// them unhandled; Escape still answers the box and leaves the entry its focus. A box with an entry has the keys from
// its posting until a click into the window's entry takes the focus from it; Enter then answers the box with the
// box's own text.
#[test]
fn uis_050a_typing_reaches_another_windows_entry_while_a_box_is_shown() {
    let mut ui = runtime(BOX_REGISTRY);
    let mut controls = Controls::default();
    let mail = ui.windows.create("background", 0).unwrap();
    ui.windows.show(mail, true);
    ui.windows.focus(mail);
    let edit = node(&ui, mail, "edit");
    let mail_root = ui.windows.window(mail).unwrap().tree.root().unwrap();
    let focused = |ui: &UiRuntime| ui.windows.window(mail).unwrap().tree.focused_entry();
    post(&mut ui, "reported", "Reported", BoxStyle::Ok, false, false);
    let box_root = ui.messages.focused().unwrap().tree.root().unwrap();

    // UIS-050: no entry has the focus, so the letter is the box's, which leaves it to the bindings.
    let frame = keys(&mut ui, &mut controls, typed_key(KeyCode::KeyW, "w").to_vec());
    assert_eq!(frame.key_routes, [KeyRoute::Unhandled; 2]);
    assert_eq!(frame.unhandled_keyboard, typed_key(KeyCode::KeyW, "w"));
    assert_eq!(controls.keys, [box_root; 2]);
    assert!(!ui.entry_has_text_focus());

    let (x, y) = window_centre(&ui, mail, "edit");
    run(&mut ui, &mut controls, pressed(x, y));
    run(&mut ui, &mut controls, released(x, y));
    assert_eq!(focused(&ui), Some(edit));
    assert!(ui.messages.focused().is_some(), "the box stays open");
    assert!(ui.entry_has_text_focus());
    assert!(!ui.typing_chat_or_command());

    // The characters and the editing keys go to the window's entry, and none is left for the bindings.
    controls.keys.clear();
    controls.take_key = true;
    let mut typing = typed_key(KeyCode::KeyW, "W").to_vec();
    typing.extend(typed_key(KeyCode::KeyI, "i"));
    typing.extend(
        [
            NamedKey::Backspace,
            NamedKey::Delete,
            NamedKey::ArrowLeft,
            NamedKey::ArrowRight,
            NamedKey::Home,
            NamedKey::End,
        ]
        .map(key),
    );
    let frame = keys(&mut ui, &mut controls, typing.clone());
    assert_eq!(frame.key_routes, vec![KeyRoute::Ui; typing.len()]);
    assert!(frame.unhandled_keyboard.is_empty());
    assert_eq!(controls.keys, vec![mail_root; typing.len()]);

    // Escape is the box's: it answers, and the entry keeps the focus and its typing.
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Escape)]).events,
        [answered("reported", BoxAnswer::Ok, None)]
    );
    assert_eq!(focused(&ui), Some(edit));
    controls.keys.clear();
    keys(&mut ui, &mut controls, vec![typed("n")]);
    assert_eq!(controls.keys, [mail_root]);

    // A box with an entry takes the focus as it is posted (Q-2529).
    controls.take_key = false;
    post(&mut ui, "charge", "Enter a charge", BoxStyle::Ok, true, false);
    keys(&mut ui, &mut controls, vec![typed("ab")]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("ab"));
    assert_eq!(focused(&ui), None);

    // A click into the window's entry takes it back from the box's entry: characters go to the window, Enter to
    // the box.
    run(&mut ui, &mut controls, pressed(x, y));
    run(&mut ui, &mut controls, released(x, y));
    assert_eq!(focused(&ui), Some(edit));
    assert_eq!(ui.messages.focused().unwrap().tree.focused_entry(), None);
    controls.keys.clear();
    controls.take_key = true;
    let frame = keys(&mut ui, &mut controls, vec![typed("c"), key(NamedKey::Backspace)]);
    assert_eq!(frame.key_routes, [KeyRoute::Ui; 2]);
    assert_eq!(controls.keys, [mail_root; 2]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("ab"));
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Enter)]).events,
        [answered("charge", BoxAnswer::Ok, Some("ab"))]
    );
    assert_eq!(focused(&ui), Some(edit));
}

#[test] // UIS-010: three independent buttons, release distance per axis and wheel notches.
fn mouse_sampling_tracks_releases_and_keeps_event_order() {
    let mut sampler = InputSampler::new(Duration::from_millis(250), 5);
    let change = |button, state, x, y, synthetic| InputEvent::MouseButton {
        button,
        state,
        position: point(x, y),
        synthetic,
    };
    for (index, button) in [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
        .into_iter()
        .enumerate()
    {
        for (ms, state, [x, y], synthetic, double) in [
            (0, ButtonState::Pressed, [10, 10], false, false),
            (10, ButtonState::Released, [10, 10], false, false),
            (50, ButtonState::Pressed, [15, 15], false, false),
            (260, ButtonState::Released, [15, 15], false, true),
            (270, ButtonState::Pressed, [21, 15], false, false),
            (280, ButtonState::Released, [21, 15], false, false),
            (290, ButtonState::Pressed, [21, 15], false, false),
            (300, ButtonState::Released, [21, 15], true, false),
            (310, ButtonState::Pressed, [21, 15], false, false),
            (320, ButtonState::Released, [21, 15], false, false),
            (580, ButtonState::Pressed, [21, 15], false, false),
            (590, ButtonState::Released, [21, 15], false, false),
        ] {
            let sample = sampler.sample(
                Duration::from_millis(ms + 1000 * index as u64),
                [change(button, state, x, y, synthetic)],
            );
            assert_eq!(
                [sample.left, sample.middle, sample.right][index],
                MouseButtonState {
                    press: state == ButtonState::Pressed,
                    release: state == ButtonState::Released,
                    held: state == ButtonState::Pressed,
                    double,
                }
            );
        }
    }
    let sample = sampler.sample(
        Duration::from_secs(10),
        [
            InputEvent::Text(TextEvent::Chars("first".into())),
            InputEvent::Wheel(WheelSteps {
                x: 1.0,
                y: -2.0,
                source: WheelSource::Lines,
            }),
            InputEvent::Text(TextEvent::Chars("second".into())),
            InputEvent::Wheel(WheelSteps {
                x: 0.5,
                y: 1.0,
                source: WheelSource::Pixels,
            }),
            InputEvent::CursorLeft,
        ],
    );
    assert_eq!(sample.wheel, [1.5, -1.0]);
    assert_eq!(sample.cursor, None);
    assert_eq!(
        sample.keyboard,
        [
            KeyboardEvent::Text(TextEvent::Chars("first".into())),
            KeyboardEvent::Text(TextEvent::Chars("second".into())),
        ]
    );
}

#[test] // UIS-010: a press already released when the frame samples is a press on that frame and a release on the next.
fn uis_010_a_click_shorter_than_a_frame_is_a_press_then_a_release() {
    let mut sampler = InputSampler::new(Duration::from_millis(250), 5);
    let state = |press, release, held, double| MouseButtonState {
        press,
        release,
        held,
        double,
    };
    for (index, button) in [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
        .into_iter()
        .enumerate()
    {
        let change = |state| InputEvent::MouseButton {
            button,
            state,
            position: point(10, 10),
            synthetic: false,
        };
        let click = || [change(ButtonState::Pressed), change(ButtonState::Released)];
        let at = |ms| Duration::from_millis(ms + 1000 * index as u64);
        let mut sample = |ms, events: Vec<InputEvent>| {
            let input = sampler.sample(at(ms), events);
            [input.left, input.middle, input.right][index]
        };
        // A press and its release between two frames: held on the frame that samples them, released on the next.
        assert_eq!(sample(0, click().into()), state(true, false, true, false));
        assert_eq!(sample(20, Vec::new()), state(false, true, false, false));
        assert_eq!(sample(40, Vec::new()), MouseButtonState::default());
        // A second one within the double-click time is a double-click on its release.
        assert_eq!(sample(60, click().into()), state(true, false, true, false));
        assert_eq!(sample(80, Vec::new()), state(false, true, false, true));
        // Held, then let go and pressed again between two frames: a release, then a press.
        assert_eq!(
            sample(500, vec![change(ButtonState::Pressed)]),
            state(true, false, true, false)
        );
        assert_eq!(
            sample(
                520,
                vec![change(ButtonState::Released), change(ButtonState::Pressed)]
            ),
            state(false, true, false, false)
        );
        assert_eq!(sample(540, Vec::new()), state(true, false, true, false));
        assert_eq!(
            sample(900, vec![change(ButtonState::Released)]),
            state(false, true, false, false)
        );
        // Two whole clicks between two frames are one.
        let twice = [click(), click()].concat();
        assert_eq!(sample(910, twice), state(true, false, true, false));
        assert_eq!(sample(920, Vec::new()), state(false, true, false, true));
        assert_eq!(sample(930, Vec::new()), MouseButtonState::default());
    }
}

#[test] // UIS-010: press, release and press again between two frames is one press, the button held after it.
fn uis_010_press_release_press_within_a_frame_is_one_press_and_stays_held() {
    let mut sampler = InputSampler::new(Duration::from_millis(250), 5);
    for (index, button) in [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
        .into_iter()
        .enumerate()
    {
        let change = |state| InputEvent::MouseButton {
            button,
            state,
            position: point(10, 10),
            synthetic: false,
        };
        let mut sample = |ms: u64, events: Vec<InputEvent>| {
            let input = sampler.sample(Duration::from_millis(ms + 1000 * index as u64), events);
            [input.left, input.middle, input.right][index]
        };
        let held = MouseButtonState {
            held: true,
            ..MouseButtonState::default()
        };
        let three = vec![
            change(ButtonState::Pressed),
            change(ButtonState::Released),
            change(ButtonState::Pressed),
        ];
        assert_eq!(sample(0, three), MouseButtonState { press: true, ..held });
        // The release and the second press within that frame show no edge of their own.
        assert_eq!(sample(20, Vec::new()), held);
        assert_eq!(sample(40, Vec::new()), held);
        assert_eq!(
            sample(500, vec![change(ButtonState::Released)]),
            MouseButtonState {
                release: true,
                ..MouseButtonState::default()
            },
            "the next release is no double-click"
        );
    }
}

#[test] // UIS-001, UIS-060, UIS-070
fn t_uis_06_frame_orders_cursor_keys_mouse_ticks_and_draw_layers() {
    let mut ui = runtime(BOX_REGISTRY);
    let back = ui.windows.create("background", 0).unwrap();
    let front = ui.windows.create("foreground", 0).unwrap();
    ui.windows.show(back, true);
    ui.windows.show(front, true);
    let root = ui.windows.window_mut(back).unwrap().tree.root().unwrap();
    ui.windows
        .window_mut(back)
        .unwrap()
        .tree
        .node_mut(root)
        .unwrap()
        .control_id = "back".into();
    let foreground = &mut ui.windows.window_mut(front).unwrap().tree;
    foreground
        .node_mut(foreground.root().unwrap())
        .unwrap()
        .control_id = "foreground".into();
    post(&mut ui, "old", "old", BoxStyle::None, false, false);
    post(&mut ui, "new", "new", BoxStyle::None, false, false);
    let box_tree = &mut ui.messages.focused_mut().unwrap().tree;
    let root = box_tree.root().unwrap();
    box_tree.node_mut(root).unwrap().control_id = "new box".into();

    let image = layout::read(
        br#"
format = 1
design_size = [1024, 768]
[root]
kind = "image"
rect = [30, 50, 37, 59]
texture = "ui/pointer.cstex"
uv = [1.0, 2.0, 8.0, 11.0]
"#,
    )
    .unwrap();
    let image = UiTree::new(&image.root, UiScale::default());
    ui.cursor
        .system
        .insert((None, CursorState::Repair), CursorShape::Help);
    ui.cursor
        .system
        .insert((Some(7), CursorState::Repair), CursorShape::Progress);
    ui.cursor.nation = Some(7);
    ui.cursor.state = CursorState::Repair;
    let mut platform = Platform::default();
    ui.cursor.update(Some(point(2, 3)), &mut platform);
    assert_eq!(platform.shapes, [CursorShape::Progress]);
    assert!(
        ui.cursor
            .bind_image(None, CursorState::Normal, &image, image.root().unwrap())
    );
    ui.cursor.mode = CursorMode::Image;
    ui.resize([1024, 768], UiScale::resolve(Some(2.0), 1.0));
    platform.trace.borrow_mut().clear();
    let mut controls = Controls {
        trace: Rc::clone(&platform.trace),
        ..Controls::default()
    };
    let KeyboardEvent::Key(event) = key(NamedKey::Escape) else {
        unreachable!()
    };
    let result = ui.frame(
        UiFrameTime {
            now: Duration::ZERO,
            elapsed: Duration::from_millis(16),
        },
        [InputEvent::CursorMoved(point(61, 74)), InputEvent::Key(event)],
        &mut platform,
        &mut controls,
    );
    assert_eq!(result.unhandled_keyboard.len(), 1);
    assert_eq!(platform.shapes, [CursorShape::Progress, CursorShape::Hidden]);
    let trace = platform.trace.borrow();
    assert_eq!(&trace[..2], ["cursor", "key"]);
    let first_mouse = trace.iter().position(|entry| entry == "mouse").unwrap();
    let first_tick = trace.iter().position(|entry| entry == "tick").unwrap();
    assert_eq!(first_mouse, 2);
    assert!(
        trace[first_mouse..first_tick]
            .iter()
            .all(|entry| entry == "mouse")
    );
    assert_eq!(&trace[first_tick..], ["tick", "tick", "tick", "tick"]);

    let mut list = UiDrawList::default();
    list.quads.push(drawn("world"));
    ui.draw(&mut controls, &mut list);
    assert_eq!(
        list.quads.iter().map(|quad| &quad.texture).collect::<Vec<_>>(),
        [
            "world",
            "back",
            "foreground",
            "hand",
            "world tips",
            "screen tip",
            "box",
            "new box",
            "ui/pointer.cstex",
        ]
        .map(|asset| UiTexture::Asset(asset.into()))
        .iter()
        .collect::<Vec<_>>()
    );
    let quad = list.quads.last().unwrap();
    assert_eq!(quad.rect, [61.0, 74.0, 75.0, 92.0]);
    assert_eq!(quad.filter, UiFilter::Linear);
    let state = list.state();
    assert!(!state.depth_test && !state.fog && !state.mipmaps);
    assert!(state.texture_times_vertex_colour && state.pixel_centres_match_texel_centres_at_scale_one);
    assert_eq!(state.source_blend, UiBlendFactor::SourceAlpha);
    assert_eq!(state.destination_blend, UiBlendFactor::InverseSourceAlpha);
}

/// Q-2044 (specs/61 `tolerance`): the host learns which draw-list quads each window of the stack painted, back to
/// front, apart from the content beneath the windows and the overlays, boxes and cursor above them; a window drawn
/// alone on a display-only screen is reported too.
#[test]
fn q2044_each_window_reports_the_quads_it_painted() {
    let mut ui = runtime(BOX_REGISTRY);
    let back = ui.windows.create("background", 0).unwrap();
    let front = ui.windows.create("foreground", 0).unwrap();
    ui.windows.show(back, true);
    ui.windows.show(front, true);
    for (id, name) in [(back, "back"), (front, "front")] {
        let tree = &mut ui.windows.window_mut(id).unwrap().tree;
        let root = tree.root().unwrap();
        tree.node_mut(root).unwrap().control_id = name.into();
    }
    post(&mut ui, "box", "box", BoxStyle::None, false, false);
    let mut controls = Controls::default();
    let mut list = UiDrawList::default();
    list.quads.push(drawn("world"));
    ui.draw(&mut controls, &mut list);
    let painted: Vec<_> = controls
        .windows
        .iter()
        .map(|(id, quads)| {
            let assets: Vec<_> = list.quads[quads.clone()]
                .iter()
                .map(|quad| quad.texture.asset_id().unwrap())
                .collect();
            (*id, assets)
        })
        .collect();
    assert_eq!(painted, [(back, vec!["back"]), (front, vec!["front"])]);

    controls.windows.clear();
    let mut list = UiDrawList::default();
    ui.draw_single_window(Some(front), &mut controls, &mut list);
    assert_eq!(controls.windows, [(front, 0..1)]);
}

#[test] // LAY-030: direct lookups and one missing-control warning across instances.
fn runtime_tree_paths_keep_last_duplicate_and_warn_per_asset() {
    let source = PANEL
        .replace("id = \"back\"", "id = \"ÉDIT\"")
        .replace("id = \"front\"", "id = \"édit\"");
    let layout = layout::read(source.as_bytes()).unwrap();
    let a = UiTree::new(&layout.root, UiScale::default());
    let b = UiTree::new(&layout.root, UiScale::default());
    assert_eq!(a.node(a.find(["Édit"]).unwrap()).unwrap().control_id, "édit");
    assert_ne!(a.find(["Édit"]), b.find(["Édit"]));
    let mut warnings = MissingControls::default();
    let mut log = Vec::new();
    for (tree, asset, path) in [
        (&a, "ui/a.cslayout", ""),
        (&a, "ui/a.cslayout", "absent"),
        (&b, "ui/a.cslayout", "also-absent"),
        (&b, "ui/b.cslayout", "absent"),
    ] {
        assert!(
            warnings
                .find(tree, asset, path, |asset, path| log
                    .push((asset.to_owned(), path.to_owned())))
                .is_none()
        );
    }
    assert_eq!(
        log,
        [
            ("ui/a.cslayout".into(), "absent".into()),
            ("ui/b.cslayout".into(), "absent".into()),
        ]
    );
}

#[cfg(feature = "dev")]
#[test]
fn t_pkg_06_reload_updates_an_open_layout() {
    let document = b"[panel]\nlayout = 'ui/panel.cslayout'\n";
    let registry = registry::read(document).unwrap();
    let mut manager = WindowManager::new(registry.clone(), [1024, 768], UiScale::default()).unwrap();
    let asset = "ui/panel.cslayout".to_owned();
    manager.insert_layout(asset.clone(), layout::read(PANEL.as_bytes()).unwrap());
    let window = manager.create("panel", 0).unwrap();
    assert!(manager.show(window, true));
    assert!(manager.window(window).unwrap().tree.find(["front"]).is_some());

    let changed = PANEL.replace("id = \"front\"", "id = \"replacement\"");
    manager.reload_layouts(
        registry,
        [(asset, layout::read(changed.as_bytes()).unwrap())].into(),
    );
    assert_eq!(manager.named_window("panel"), Some(window));
    assert!(manager.visible().any(|(id, _)| id == window));
    let tree = &manager.window(window).unwrap().tree;
    assert!(tree.find(["front"]).is_none());
    assert!(tree.find(["replacement"]).is_some());
}

#[test]
fn t_uis_020_empty_window_and_previous_cursor_position_shield_clicks() {
    let mut ui = runtime(
        "[lower]
layout = 'ui/panel.cslayout'
[shield]
layout = 'ui/panel.cslayout'
styles = ['keep_on_hide_all']",
    );
    let lower = ui.windows.create("lower", 0).unwrap();
    let shield = ui.windows.create("shield", 0).unwrap();
    ui.windows.move_to(shield, [200, 200]);
    ui.windows.show(lower, true);
    ui.windows.show(shield, true);
    let mut controls = Controls::default();
    let still = UiInput {
        cursor: Some(point(310, 280)),
        ..UiInput::default()
    };
    assert!(run(&mut ui, &mut controls, still).mouse_used);
    assert_eq!(ui.windows.focused(), Some(lower));

    let frame = run(&mut ui, &mut controls, pressed(30, 50));
    assert!(frame.mouse_used);
    assert!(frame.events.is_empty());
    assert_eq!(ui.windows.focused(), Some(lower));
    assert_eq!(
        run(&mut ui, &mut controls, pressed(30, 50)).events,
        [UiEvent::Click {
            node: node(&ui, lower, "front")
        }]
    );
    assert_eq!(visible(&ui), [lower, shield]);
    let move_to_shield = UiInput {
        cursor: Some(point(310, 280)),
        ..UiInput::default()
    };
    assert!(run(&mut ui, &mut controls, move_to_shield).mouse_used);
    assert_eq!(ui.windows.focused(), Some(lower));
    assert!(run(&mut ui, &mut controls, pressed(310, 280)).mouse_used);
    assert_eq!(visible(&ui), [shield, lower]);
    assert_eq!(ui.windows.focused(), Some(shield));
}

#[test]
fn t_uis_022_click_raises_never_focus_below_always_on_top() {
    let mut ui = runtime(
        "[ordinary]
layout = 'ui/panel.cslayout'
[panel]
layout = 'ui/panel.cslayout'
styles = ['never_focus']
[overlay]
layout = 'ui/panel.cslayout'
styles = ['always_on_top', 'never_focus']",
    );
    let ordinary = ui.windows.create("ordinary", 0).unwrap();
    let panel = ui.windows.create("panel", 0).unwrap();
    let overlay = ui.windows.create("overlay", 0).unwrap();
    ui.windows.move_to(panel, [200, 200]);
    ui.windows.move_to(overlay, [400, 400]);
    for id in [panel, ordinary, overlay] {
        assert!(ui.windows.show(id, true));
    }
    let mut controls = Controls::default();
    let p = point(310, 280);
    assert!(
        run(
            &mut ui,
            &mut controls,
            UiInput {
                cursor: Some(p),
                ..UiInput::default()
            }
        )
        .mouse_used
    );
    assert_eq!(visible(&ui), [overlay, ordinary, panel]);
    assert!(run(&mut ui, &mut controls, pressed(310, 280)).mouse_used);
    assert_eq!(visible(&ui), [overlay, panel, ordinary]);
    assert_eq!(ui.windows.focused(), Some(ordinary));
}

#[test]
fn t_uis_052_hidden_boxes_keep_mouse_and_keys_and_shield_the_previous_position() {
    let mut ui = runtime(BOX_REGISTRY);
    let background = ui.windows.create("background", 0).unwrap();
    ui.windows.show(background, true);
    post(&mut ui, "wait", "working", BoxStyle::None, false, false);
    ui.boxes_hidden = true;
    let mut controls = Controls::default();
    let still = UiInput {
        cursor: Some(point(510, 400)),
        ..UiInput::default()
    };
    assert!(run(&mut ui, &mut controls, still).mouse_used);
    let frame = run(&mut ui, &mut controls, pressed(30, 50));
    assert!(frame.mouse_used);
    assert!(frame.events.is_empty());
    let mut draw = UiDrawList::default();
    ui.draw(&mut controls, &mut draw);
    assert!(!draw.quads.contains(&drawn("box")));
    let mut input = UiInput::default();
    input.keyboard.push(key(NamedKey::Enter));
    controls.take_key = true;
    run(&mut ui, &mut controls, input);
    assert_eq!(
        controls.keys,
        [ui.messages.focused().unwrap().tree.root().unwrap()]
    );
}

/// Records each window tick by the ticked window's root control.
#[derive(Default)]
struct Ticks(Vec<String>);

impl UiBehaviour for Ticks {
    fn tick(&mut self, tree: &mut UiTree, _: f64, _: &mut Vec<UiEvent>) {
        let root = tree.node(tree.root().unwrap()).unwrap();
        self.0.push(root.control_id.clone());
    }
}

fn name_root(ui: &mut UiRuntime, window: WindowId, name: &str) {
    let tree = &mut ui.windows.window_mut(window).unwrap().tree;
    let root = tree.root().unwrap();
    tree.node_mut(root).unwrap().control_id = name.into();
}

#[test] // T-ENG-01, ENG-012: a window opened during a frame first ticks at the next window tick (UIS-001 step 5).
fn eng_012_a_window_opened_mid_frame_first_ticks_at_the_next_ui_step() {
    let mut ui = runtime(BOX_REGISTRY);
    let by_key = ui.windows.create("background", 0).unwrap();
    let later = ui.windows.create("foreground", 0).unwrap();
    name_root(&mut ui, by_key, "by key");
    name_root(&mut ui, later, "later");
    let mut ticks = Ticks::default();
    let input = UiInput {
        keyboard: vec![key(NamedKey::Enter)],
        ..UiInput::default()
    };
    // F5: a key handled in step 3 opens a window; step 5 of the same F5 ticks it, once.
    ui.frame_sampled_with_key_hook(
        input,
        Duration::from_millis(16),
        &mut Platform::default(),
        &mut ticks,
        |_, windows, stage| matches!(stage, cs_ui::KeyStage::BeforeWindow) && windows.show(by_key, true),
    );
    assert_eq!(ticks.0, ["by key"]);
    // After F5 (a message at F6, say), another opens: nothing ticks it in this frame.
    assert!(ui.windows.show(later, true));
    assert_eq!(ticks.0, ["by key"]);
    // The next frame's F5 ticks each open window once.
    ui.frame_sampled(
        UiInput::default(),
        Duration::from_millis(16),
        &mut Platform::default(),
        &mut ticks,
    );
    ticks.0.sort();
    assert_eq!(ticks.0, ["by key", "by key", "later"]);
}

fn answered(role: &str, answer: BoxAnswer, text: Option<&str>) -> UiEvent {
    UiEvent::BoxAnswered {
        role: role.into(),
        answer,
        text: text.map(str::to_owned),
    }
}

fn typed(text: &str) -> KeyboardEvent {
    KeyboardEvent::Text(TextEvent::Chars(text.into()))
}

fn keys(ui: &mut UiRuntime, controls: &mut Controls, keyboard: Vec<KeyboardEvent>) -> UiFrame {
    run(
        ui,
        controls,
        UiInput {
            keyboard,
            ..UiInput::default()
        },
    )
}

#[test] // T-UIS-03 (UIS-051): ok-cancel answers by key, enabled answers, and a prompt edited without entry controls.
fn t_uis_03_ok_cancel_keys_and_a_minimal_prompt() {
    let mut ui = runtime(BOX_REGISTRY);
    let mut controls = Controls::default();
    post(&mut ui, "pair", "ok or cancel", BoxStyle::OkCancel, false, false);
    let message = ui.messages.focused().unwrap();
    let shown: Vec<_> = ["ok", "yes", "no", "cancel"]
        .into_iter()
        .filter(|name| message.tree.is_visible(message.tree.find([*name]).unwrap()))
        .collect();
    assert_eq!(shown, ["ok", "cancel"]);
    assert!(message.has_answer(BoxAnswer::Ok) && message.has_answer(BoxAnswer::Cancel));
    assert!(!message.has_answer(BoxAnswer::Yes) && !message.has_answer(BoxAnswer::No));
    // A disabled button is not an available answer.
    let message = ui.messages.focused_mut().unwrap();
    let cancel = message.tree.find(["cancel"]).unwrap();
    message.tree.node_mut(cancel).unwrap().disabled = true;
    assert!(!message.has_answer(BoxAnswer::Cancel));
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Escape)]).events,
        [answered("pair", BoxAnswer::Cancel, None)]
    );
    post(&mut ui, "pair", "ok or cancel", BoxStyle::OkCancel, false, false);
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Enter)]).events,
        [answered("pair", BoxAnswer::Ok, None)]
    );

    // A box posted without a prompt ignores prompt text until a prompt is configured.
    post(&mut ui, "name", "enter a name", BoxStyle::Ok, false, false);
    let message = ui.messages.focused_mut().unwrap();
    message.set_prompt_text("ignored");
    assert_eq!(message.prompt_text(), None);
    assert!(message.configure_prompt(4));
    assert_eq!(message.prompt_text(), Some(""));
    let entry = message.tree.find(["entry"]).unwrap();
    assert_eq!(message.tree.focused_entry(), Some(entry));
    assert!(!message.tree.node(entry).unwrap().hidden);
    let layout::NodeKind::Entry(options) = &message.tree.node(entry).unwrap().kind else {
        unreachable!()
    };
    assert_eq!(options.max_bytes, 4);
    // Typing stops at the prompt's byte limit; Backspace removes one grapheme.
    keys(&mut ui, &mut controls, vec![typed("abcdef")]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("abcd"));
    keys(
        &mut ui,
        &mut controls,
        vec![
            key(NamedKey::Backspace),
            KeyboardEvent::Text(TextEvent::CompositionCommit("e\u{301}".into())),
        ],
    );
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("abc"));
    keys(&mut ui, &mut controls, vec![typed("\u{e9}")]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("abc"));
    keys(
        &mut ui,
        &mut controls,
        vec![typed("d"), key(NamedKey::Backspace), key(NamedKey::Backspace)],
    );
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("ab"));
    // A released key and an empty prompt's Backspace change nothing.
    let mut released = key(NamedKey::Backspace);
    if let KeyboardEvent::Key(event) = &mut released {
        event.state = ButtonState::Released;
    }
    keys(&mut ui, &mut controls, vec![released]);
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), Some("ab"));
    assert_eq!(
        keys(&mut ui, &mut controls, vec![key(NamedKey::Enter)]).events,
        [answered("name", BoxAnswer::Ok, Some("ab"))]
    );

    // Without a bound entry there is nothing to configure.
    ui.messages.post(
        &ui.windows,
        0,
        BoxRequest {
            text: "no entry".into(),
            style: BoxStyle::Ok,
            ..BoxRequest::default()
        },
        BoxControls {
            entry: "",
            ..BoxControls::default()
        },
    );
    assert!(!ui.messages.focused_mut().unwrap().configure_prompt(8));
    assert_eq!(ui.messages.focused().unwrap().prompt_text(), None);
}

#[test] // T-UIS-03 (UIS-051): a press shows the button pressed and plays its click; only a release over it answers.
fn t_uis_03_box_buttons_answer_only_on_release_over_them() {
    let mut ui = runtime(BOX_REGISTRY);
    post(&mut ui, "choice", "yes or no", BoxStyle::YesNo, true, false);
    let message = ui.messages.focused_mut().unwrap();
    let yes = message.tree.find(["yes"]).unwrap();
    let entry = message.tree.find(["entry"]).unwrap();
    message.tree.node_mut(yes).unwrap().sounds.click = Some("sound/click.ogg".into());
    let visual = |ui: &UiRuntime| {
        ui.messages
            .focused()
            .unwrap()
            .tree
            .node(yes)
            .unwrap()
            .button_visual
    };
    let frame = |ui: &mut UiRuntime, input| {
        ui.frame_sampled(
            input,
            Duration::from_millis(16),
            &mut Platform::default(),
            &mut (),
        )
    };

    // The yes button is at [462, 389, 482, 414] in the centred box.
    let first = frame(&mut ui, pressed(470, 400));
    assert_eq!(
        first.events,
        [UiEvent::PlaySound {
            asset: "sound/click.ogg".into()
        }]
    );
    assert_eq!(visual(&ui), ButtonVisual::Pressed);
    // Held outside the button, the box still owns the pointer, the press ends (Q-2502), and releasing there
    // answers nothing.
    assert!(frame(&mut ui, held(700, 700)).mouse_used);
    assert_eq!(visual(&ui), ButtonVisual::Normal);
    let release = frame(&mut ui, released(700, 700));
    assert!(release.events.is_empty());
    assert_eq!(visual(&ui), ButtonVisual::Normal);
    assert_eq!(ui.messages.visible().count(), 1);

    // A press on the entry gives it text focus back.
    ui.messages.focused_mut().unwrap().tree.focus_entry(None);
    assert!(frame(&mut ui, pressed(420, 370)).mouse_used);
    assert_eq!(ui.messages.focused().unwrap().tree.focused_entry(), Some(entry));
    frame(&mut ui, released(420, 370));

    frame(&mut ui, pressed(470, 400));
    let release = frame(&mut ui, released(470, 400));
    assert_eq!(release.events, [answered("choice", BoxAnswer::Yes, Some(""))]);
    assert!(ui.messages.focused().is_none());
}

#[test] // INP-025 (UIS-023): passes_escape refocuses and the new focus gets the Escape once; ignores_escape keeps it;
// a focused chat-style entry with ignores_escape keeps it from any window.
fn inp_025_escape_passes_to_the_refocused_window_or_stops() {
    let mut ui = runtime(
        r#"
[base]
layout = "ui/panel.cslayout"
[passer]
layout = "ui/panel.cslayout"
styles = ["passes_escape", "keep_on_hide_all"]
[lone]
layout = "ui/panel.cslayout"
styles = ["passes_escape"]
[stubborn]
layout = "ui/panel.cslayout"
styles = ["ignores_escape"]
[chat]
layout = "ui/panel.cslayout"
styles = ["never_focus", "ignores_escape"]
"#,
    );
    let [base, passer, lone, stubborn, chat] =
        ["base", "passer", "lone", "stubborn", "chat"].map(|name| ui.windows.create(name, 0).unwrap());
    let root = |ui: &UiRuntime, id| ui.windows.window(id).unwrap().tree.root().unwrap();
    let mut controls = Controls {
        take_key: true,
        ..Controls::default()
    };
    ui.windows.show(base, true);
    ui.windows.show(passer, true);
    // A keep_on_hide_all window takes focus only when asked directly.
    assert_eq!(ui.windows.focused(), Some(base));
    ui.windows.focus(passer);
    assert_eq!(ui.windows.focused(), Some(base));
    ui.windows.focus_overlay(passer);
    assert_eq!(ui.windows.focused(), Some(passer));
    let frame = keys(&mut ui, &mut controls, vec![key(NamedKey::Escape)]);
    assert_eq!(frame.key_routes, [KeyRoute::Ui]);
    assert_eq!(controls.keys, [root(&ui, base)]);
    assert_eq!(ui.windows.focused(), Some(base));
    assert_eq!(visible(&ui), [base, passer]);

    // A passes_escape window that is itself the refocus target keeps the key from everyone.
    ui.windows.show(lone, true);
    let frame = keys(&mut ui, &mut controls, vec![key(NamedKey::Escape)]);
    assert_eq!(frame.key_routes, [KeyRoute::Suppressed]);
    ui.windows.show(stubborn, true);
    let frame = keys(&mut ui, &mut controls, vec![key(NamedKey::Escape)]);
    assert_eq!(frame.key_routes, [KeyRoute::Suppressed]);
    assert_eq!(ui.windows.focused(), Some(stubborn));
    assert_eq!(controls.keys.len(), 1);

    // A prioritised entry gets keys while another window has focus; its ignores_escape stops Escape.
    ui.windows.hide(stubborn);
    ui.windows.hide(lone);
    ui.windows.show(chat, true);
    let edit = node(&ui, chat, "edit");
    ui.windows.prioritise_entry(chat);
    assert_eq!(ui.windows.priority_entry_window(), None);
    ui.windows.window_mut(chat).unwrap().tree.focus_entry(Some(edit));
    assert_eq!(ui.windows.priority_entry_window(), Some(chat));
    assert_eq!(ui.windows.keyboard_target(), Some(chat));
    assert!(ui.typing_chat_or_command());
    let frame = keys(
        &mut ui,
        &mut controls,
        vec![key(NamedKey::Escape), key(NamedKey::Enter)],
    );
    assert_eq!(frame.key_routes, [KeyRoute::Suppressed, KeyRoute::Ui]);
    assert_eq!(controls.keys[1..], [root(&ui, chat)]);
    // Focusing another window clears the prioritised entry's text focus.
    ui.windows.focus(base);
    assert_eq!(ui.windows.priority_entry_window(), None);
    assert_eq!(ui.windows.keyboard_target(), Some(base));
}

#[test] // UIS-022, UIS-023: a window stacked below another stays behind it; hide-all can keep one window; a window
// hidden by hide-all is not reopened by a managed show; a passive window shows without focus or input.
fn t_uis_023_stacking_hide_all_except_and_passive_windows() {
    let mut ui = runtime(
        r#"
[a]
layout = "ui/panel.cslayout"
[b]
layout = "ui/panel.cslayout"
[c]
layout = "ui/panel.cslayout"
[d]
layout = "ui/panel.cslayout"
"#,
    );
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| ui.windows.create(name, 0).unwrap());
    ui.windows.stack_below(a, a);
    ui.windows.stack_below(a, b);
    ui.windows.show(b, true);
    ui.windows.show(a, true);
    // Opening raises the lower window only as far as the window it is stacked below, which keeps focus.
    assert_eq!(visible(&ui), [b, a]);
    assert_eq!(ui.windows.focused(), Some(b));
    ui.windows.focus(a);
    assert_eq!(visible(&ui), [b, a]);
    assert_eq!(ui.windows.focused(), Some(a));
    // Dropping the upper window releases the stacking.
    assert!(ui.windows.drop_window(b));
    assert!(!ui.windows.drop_window(b));
    assert_eq!(ui.windows.named_window("b"), None);
    let b = ui.windows.create("b", 0).unwrap();
    ui.windows.show(b, true);
    ui.windows.focus(a);
    assert_eq!(visible(&ui), [a, b]);

    // Layout styles can be added at run time and cleared again.
    ui.windows.add_layout_style(b, WindowStyle::AlwaysOnTop);
    ui.windows.add_layout_style(b, WindowStyle::AlwaysOnTop);
    ui.windows.focus(a);
    assert_eq!(visible(&ui), [b, a]);
    ui.windows.clear_layout_styles(b);
    assert!(!ui.windows.window(b).unwrap().has_style(WindowStyle::AlwaysOnTop));
    ui.windows.focus(a);
    assert_eq!(visible(&ui), [a, b]);

    ui.windows.show(c, true);
    ui.windows.hide_all_except(Some(c), &[d]);
    assert_eq!(visible(&ui), [c]);
    assert_eq!(ui.windows.focused(), Some(c));
    for id in [a, b, d] {
        assert!(ui.windows.window(id).unwrap().hidden_by_hide_all());
    }
    assert!(!ui.windows.window(c).unwrap().hidden_by_hide_all());
    assert!(!ui.windows.show_managed(a));
    assert!(!ui.windows.window(a).unwrap().visible());
    assert!(ui.windows.show(a, true));
    assert!(!ui.windows.window(a).unwrap().hidden_by_hide_all());
    assert!(!ui.windows.show_managed(a), "already showing");

    // Hiding an overlay without refocus leaves nothing focused.
    ui.windows.focus(c);
    ui.windows.hide_without_refocus(c);
    assert_eq!(ui.windows.focused(), None);
    assert_eq!(visible(&ui), [a]);

    ui.windows.show_passive(d);
    assert_eq!(visible(&ui), [d, a]);
    let window = ui.windows.window(d).unwrap();
    assert!(!window.accepts_input() && !window.allows_hover());
    ui.windows.focus(d);
    ui.windows.focus_overlay(d);
    assert_ne!(ui.windows.focused(), Some(d));
    // The press goes through the passive window to the one below it.
    let a_front = node(&ui, a, "front");
    ui.windows.drain_events().for_each(drop);
    let mut controls = Controls::default();
    assert_eq!(
        run(&mut ui, &mut controls, pressed(30, 50)).events,
        [UiEvent::Click { node: a_front }]
    );
}

#[test] // UIS-027: live instances of an entry, restore eligibility, and copies of ordinary entries.
fn t_uis_027_instances_named_follow_restore_eligibility() {
    let mut ui = runtime(
        r#"
[copy]
layout = "ui/panel.cslayout"
template = true
[plain]
layout = "ui/panel.cslayout"
"#,
    );
    assert!(ui.windows.instantiate("plain", 0).is_none());
    assert!(ui.windows.instantiate_copy("missing", 0).is_none());
    assert!(ui.windows.instantiate_layout("missing", 0).is_none());
    let first = ui.windows.instantiate("copy", 0).unwrap();
    let second = ui.windows.instantiate("copy", 0).unwrap();
    assert_eq!(ui.windows.instances_named("copy"), [first, second]);
    ui.windows.set_restore_eligible(first, false);
    assert!(!ui.windows.window(first).unwrap().restore_eligible());
    assert_eq!(ui.windows.instances_named("copy"), [second]);

    let plain = ui.windows.create("plain", 0).unwrap();
    let copy = ui.windows.instantiate_copy("plain", 0).unwrap();
    let layout = ui.windows.instantiate_layout("plain", 0).unwrap();
    assert_eq!(ui.windows.instances_named("plain"), [plain, copy, layout]);
    assert_eq!(ui.windows.named_window("plain"), Some(plain));
    // Each is independent: moving one leaves the others in place.
    ui.windows.move_to(copy, [300, 300]);
    assert_eq!(ui.windows.window(plain).unwrap().rect(), [10, 10, 130, 110]);
    assert_eq!(ui.windows.window(layout).unwrap().rect(), [10, 10, 130, 110]);
    assert_eq!(ui.windows.window(copy).unwrap().rect(), [300, 300, 420, 400]);
}

#[test] // UIS-021, UIS-020: a locked window does not drag; a suspended pointer reaches nothing; a capturing
// window takes presses anywhere; exclusive mouse can be set and cleared at run time.
fn t_uis_021_locks_suspension_capture_and_exclusive_mouse() {
    let mut ui = runtime(
        r#"
[a]
layout = "ui/panel.cslayout"
[b]
layout = "ui/panel.cslayout"
"#,
    );
    let [a, b] = ["a", "b"].map(|name| ui.windows.create(name, 0).unwrap());
    ui.windows.move_to(b, [300, 300]);
    ui.windows.show(a, true);
    ui.windows.show(b, true);
    let mut controls = Controls::default();
    let front = node(&ui, a, "front");

    ui.windows.set_locked(a, true);
    run(&mut ui, &mut controls, pressed(20, 15));
    run(&mut ui, &mut controls, held(60, 55));
    run(&mut ui, &mut controls, released(60, 55));
    assert_eq!(ui.windows.window(a).unwrap().rect(), [10, 10, 130, 110]);
    // Locking during a drag ends it.
    ui.windows.set_locked(a, false);
    run(&mut ui, &mut controls, pressed(20, 15));
    run(&mut ui, &mut controls, held(30, 15));
    assert_eq!(ui.windows.dragged_window(), Some(a));
    ui.windows.set_locked(a, true);
    assert_eq!(ui.windows.dragged_window(), None);
    run(&mut ui, &mut controls, held(60, 15));
    run(&mut ui, &mut controls, released(60, 15));
    assert_eq!(ui.windows.window(a).unwrap().rect(), [20, 10, 140, 110]);
    ui.windows.set_locked(a, false);

    // Suspending a window's pointer stops its clicks and its drag, and reports the previous state.
    run(&mut ui, &mut controls, pressed(30, 15));
    assert_eq!(ui.windows.dragged_window(), Some(a));
    assert!(!ui.windows.suspend_pointer(a, true));
    assert_eq!(ui.windows.dragged_window(), None);
    run(&mut ui, &mut controls, released(30, 15));
    let frame = run(&mut ui, &mut controls, pressed(40, 50));
    assert!(!frame.events.contains(&UiEvent::Click { node: front }));
    assert!(ui.windows.suspend_pointer(a, false));
    run(&mut ui, &mut controls, released(40, 50));
    assert_eq!(
        run(&mut ui, &mut controls, pressed(40, 50)).events,
        [UiEvent::Click { node: front }]
    );
    run(&mut ui, &mut controls, released(40, 50));

    // A capturing window claims a press anywhere in the viewport.
    let away = UiInput {
        cursor: Some(point(900, 700)),
        ..UiInput::default()
    };
    run(&mut ui, &mut controls, away.clone());
    assert!(!run(&mut ui, &mut controls, pressed(900, 700)).mouse_used);
    ui.windows.set_capturing(a, true);
    assert!(run(&mut ui, &mut controls, pressed(900, 700)).mouse_used);
    ui.windows.set_capturing(a, false);
    run(&mut ui, &mut controls, released(900, 700));
    run(&mut ui, &mut controls, away);
    assert!(!run(&mut ui, &mut controls, pressed(900, 700)).mouse_used);

    // An exclusive window takes every press while focused, until cleared.
    ui.windows.focus(a);
    ui.windows.set_exclusive_mouse(a, true);
    ui.windows.set_exclusive_mouse(a, true);
    let b_front = node(&ui, b, "front");
    let frame = run(&mut ui, &mut controls, pressed(330, 350));
    assert!(frame.mouse_used && frame.events.is_empty());
    ui.windows.set_exclusive_mouse(a, false);
    assert_eq!(
        run(&mut ui, &mut controls, pressed(330, 350)).events,
        [UiEvent::Click { node: b_front }]
    );
}

#[test] // UIS-026: restored coordinates are clamped to the viewport; only a saving window keeps them on resize.
fn t_uis_026_restore_position_clamps_and_marks_saved_axes() {
    let mut ui = runtime(
        r#"
[saved]
layout = "ui/panel.cslayout"
save_position = true
[unsaved]
layout = "ui/panel.cslayout"
"#,
    );
    let [saved, unsaved] = ["saved", "unsaved"].map(|name| ui.windows.create(name, 0).unwrap());
    for id in [saved, unsaved] {
        ui.windows.restore_position(id, [None, None]);
        assert_eq!(ui.windows.window(id).unwrap().rect(), [10, 10, 130, 110]);
        ui.windows.restore_position(id, [Some(5_000), None]);
        assert_eq!(ui.windows.window(id).unwrap().rect(), [904, 10, 1024, 110]);
    }
    ui.windows.restore_position(saved, [None, Some(-20)]);
    assert_eq!(ui.windows.window(saved).unwrap().rect(), [904, 0, 1024, 100]);
    ui.resize([2048, 768], UiScale::default());
    assert_eq!(ui.windows.window(saved).unwrap().rect(), [904, 0, 1024, 100]);
    assert_eq!(ui.windows.window(unsaved).unwrap().rect(), [10, 10, 130, 110]);
    // A window that does not save its position cannot be restored from saved fields.
    assert!(!ui.windows.restore_fields(unsaved, Default::default()));
}

#[test] // LAY-040, LAY-041: an anchored window follows its live reference; a preview is placed like the window.
fn lay_041_anchor_follows_its_reference_and_preview_matches_placement() {
    let mut ui = runtime(
        r#"
[reference]
layout = "ui/panel.cslayout"
[other]
layout = "ui/panel.cslayout"
[panel]
layout = "ui/panel.cslayout"
place = { anchor = { edge = "bottom-left", after = "reference" } }
"#,
    );
    let (asset, preview) = ui.windows.preview_tree("panel", 0).unwrap();
    assert_eq!(asset, "ui/panel.cslayout");
    assert_eq!(
        preview.node(preview.root().unwrap()).unwrap().rect,
        ui.windows.placement_for("panel", 0, false)
    );
    assert_eq!(ui.windows.placement_for("panel", 0, false), [10, 110, 130, 210]);
    assert!(ui.windows.preview_tree("missing", 0).is_none());

    let reference = ui.windows.create("reference", 0).unwrap();
    let other = ui.windows.create("other", 0).unwrap();
    let panel = ui.windows.create("panel", 0).unwrap();
    assert_eq!(ui.windows.window(panel).unwrap().rect(), [10, 110, 130, 210]);
    ui.windows.move_to(reference, [200, 300]);
    ui.windows.move_to(other, [500, 500]);
    // Only the anchor's own reference moves it, and only an anchored window follows.
    ui.windows.follow_anchor(panel, other);
    assert_eq!(ui.windows.window(panel).unwrap().rect(), [10, 110, 130, 210]);
    ui.windows.follow_anchor(other, reference);
    assert_eq!(ui.windows.window(other).unwrap().rect(), [500, 500, 620, 600]);
    ui.windows.follow_anchor(panel, reference);
    assert_eq!(ui.windows.window(panel).unwrap().rect(), [200, 400, 320, 500]);
    let front = node(&ui, panel, "front");
    assert_eq!(
        ui.windows.window(panel).unwrap().tree.node(front).unwrap().rect,
        [210, 430, 240, 460]
    );
}

#[test] // UIS-021: a popup has one owner, attachments cannot cycle, and dropping a popup detaches it.
fn t_uis_021_popup_has_one_owner_and_detaches_when_dropped() {
    let mut ui = runtime(
        r#"
[owner]
layout = "ui/panel.cslayout"
[second]
layout = "ui/panel.cslayout"
[popup]
layout = "ui/panel.cslayout"
"#,
    );
    let [owner, second, popup] = ["owner", "second", "popup"].map(|name| ui.windows.create(name, 0).unwrap());
    for id in [owner, popup] {
        ui.windows.show(id, true);
    }
    ui.windows.focus(owner);
    assert!(ui.windows.attach_popup(owner, Some(popup)));
    assert_eq!(ui.windows.focused_target(), Some(popup));
    assert!(!ui.windows.attach_popup(second, Some(popup)));
    assert!(!ui.windows.attach_popup(owner, Some(owner)));
    assert!(ui.windows.drop_window(popup));
    assert_eq!(ui.windows.focused_target(), Some(owner));
    // The dropped popup no longer counts as attached, so the owner can itself become a popup.
    assert!(ui.windows.attach_popup(second, Some(owner)));
    assert!(ui.windows.attach_popup(second, None));
    let popup = ui.windows.create("popup", 0).unwrap();
    assert!(ui.windows.attach_popup(second, Some(popup)));
    // Detaching frees the popup for another owner.
    assert!(ui.windows.attach_popup(second, None));
    assert!(ui.windows.attach_popup(owner, Some(popup)));
}

#[test] // UIS-025, UIS-026: slides from the top, bottom and right edges; an offset during a slide moves its target;
// a saved hidden row hides a sliding window at once.
fn t_uis_025_slides_from_each_edge_and_stop_when_restored_hidden() {
    let mut ui = runtime(
        r#"
[top]
layout = "ui/panel.cslayout"
slide = { from = "top", speed = 100000, min_step = 1 }
[bottom]
layout = "ui/panel.cslayout"
slide = { from = "bottom", speed = 100000, min_step = 1 }
[right]
layout = "ui/panel.cslayout"
slide = { from = "right", speed = 1, min_step = 10 }
save_position = true
"#,
    );
    let [top, bottom, right] = ["top", "bottom", "right"].map(|name| ui.windows.create(name, 0).unwrap());
    let rect = |ui: &UiRuntime, id| ui.windows.window(id).unwrap().rect();
    let step = |ui: &mut UiRuntime| {
        ui.frame_sampled(
            UiInput::default(),
            Duration::from_millis(100),
            &mut Platform::default(),
            &mut (),
        );
    };
    for id in [top, bottom, right] {
        ui.windows.show(id, true);
    }
    assert_eq!(rect(&ui, top), [10, -100, 130, 0]);
    assert_eq!(rect(&ui, bottom), [10, 768, 130, 868]);
    assert_eq!(rect(&ui, right), [1024, 10, 1144, 110]);
    assert!(ui.windows.window(right).unwrap().sliding());
    step(&mut ui);
    assert_eq!(rect(&ui, top), [10, 10, 130, 110]);
    assert_eq!(rect(&ui, bottom), [10, 10, 130, 110]);
    assert!(!ui.windows.window(top).unwrap().sliding());
    // The slow slide moves by its minimum step; an offset moves both it and its target.
    assert_eq!(rect(&ui, right), [1014, 10, 1134, 110]);
    ui.windows.offset_window(right, [0, 5]);
    assert_eq!(rect(&ui, right), [1014, 15, 1134, 115]);
    step(&mut ui);
    assert_eq!(rect(&ui, right), [1004, 15, 1124, 115]);
    assert_eq!(
        ui.windows.saved_windows().collect::<Vec<_>>(),
        [(
            "right",
            SavedWindow {
                x: 10,
                y: 15,
                w: 120,
                h: 100,
                visible: true,
                locked: false
            }
        )]
    );
    // A restored row that hides the window ends the slide at its resting place.
    assert!(ui.windows.restore_fields(
        right,
        cs_ui::windows::SavedWindowFields {
            visible: Some(false),
            ..Default::default()
        }
    ));
    let window = ui.windows.window(right).unwrap();
    assert!(!window.visible() && !window.sliding());
    assert_eq!(window.rect(), [10, 15, 130, 115]);
    assert_eq!(visible(&ui), [bottom, top]);
}

#[test] // UIS-020: a window's live hit region limits the presses it takes, and pass-through regions let the
// pointer through to whatever is below.
fn t_uis_020_hit_regions_and_pass_through_regions() {
    let mut ui = runtime(
        r#"
[lower]
layout = "ui/panel.cslayout"
[upper]
layout = "ui/panel.cslayout"
"#,
    );
    let [lower, upper] = ["lower", "upper"].map(|name| ui.windows.create(name, 0).unwrap());
    ui.windows.show(lower, true);
    ui.windows.show(upper, true);
    let mut controls = Controls::default();
    let (lower_front, upper_front) = (node(&ui, lower, "front"), node(&ui, upper, "front"));
    assert_eq!(
        run(&mut ui, &mut controls, pressed(30, 50)).events,
        [UiEvent::Click { node: upper_front }]
    );
    run(&mut ui, &mut controls, released(30, 50));
    // Only the edit control is the upper window's live region now.
    let edit = node(&ui, upper, "edit");
    ui.windows.set_window_pointer(
        upper,
        cs_ui::windows::WindowPointer {
            hit: Some(edit),
            ..Default::default()
        },
    );
    assert_eq!(
        run(&mut ui, &mut controls, pressed(30, 50)).events,
        [UiEvent::Click { node: lower_front }]
    );
    run(&mut ui, &mut controls, released(30, 50));
    assert_eq!(visible(&ui), [lower, upper]);

    // Over a pass-through region a resting pointer is not used by the window.
    ui.windows.hide(lower);
    ui.windows
        .set_window_pointer(upper, cs_ui::windows::WindowPointer::default());
    let still = |x, y| UiInput {
        cursor: Some(point(x, y)),
        ..UiInput::default()
    };
    run(&mut ui, &mut controls, still(600, 600));
    assert!(run(&mut ui, &mut controls, still(30, 50)).mouse_used);
    run(&mut ui, &mut controls, still(600, 600));
    let back = node(&ui, upper, "back");
    ui.windows.set_window_pointer(
        upper,
        cs_ui::windows::WindowPointer {
            pass_through: vec![back],
            ..Default::default()
        },
    );
    assert!(!run(&mut ui, &mut controls, still(30, 50)).mouse_used);
    assert!(run(&mut ui, &mut controls, still(100, 20)).mouse_used);
    // Narrowing the region leaves the controls where they are.
    ui.windows.set_region(upper, [10, 10, 60, 60]);
    assert_eq!(ui.windows.window(upper).unwrap().rect(), [10, 10, 60, 60]);
    assert_eq!(
        ui.windows.window(upper).unwrap().tree.node(edit).unwrap().rect,
        [20, 75, 80, 95]
    );
}

#[test] // LAY-040, UIS-027: a nation variant replaces the layout under the same id; templates restore nothing.
fn lay_040_nation_variant_relayouts_under_the_same_window() {
    let mut ui = runtime(
        r#"
[varied]
layout = { 1 = "ui/panel.cslayout", 2 = "ui/box.cslayout" }
[copy]
layout = "ui/panel.cslayout"
template = true
save_position = true
"#,
    );
    let id = ui.windows.create("varied", 1).unwrap();
    assert_eq!(
        ui.windows.window(id).unwrap().layout_asset(),
        Some("ui/panel.cslayout")
    );
    assert!(ui.windows.window(id).unwrap().tree.find(["front"]).is_some());
    assert_eq!(ui.windows.create("varied", 2), Some(id));
    let window = ui.windows.window(id).unwrap();
    assert_eq!(window.layout_asset(), Some("ui/box.cslayout"));
    assert!(window.tree.find(["front"]).is_none());
    assert!(window.tree.find(["message"]).is_some());
    assert_eq!(window.rect(), [30, 50, 230, 150]);
    let copy = ui.windows.instantiate("copy", 0).unwrap();
    assert!(!ui.windows.restore(
        copy,
        SavedWindow {
            x: 1,
            y: 1,
            w: 1,
            h: 1,
            visible: true,
            locked: false
        }
    ));
    assert!(!ui.windows.window(copy).unwrap().visible());
}

#[test] // GST-055, UIS-022 (Q-2050): owned windows sit directly in front of their owner, the last attached front-most,
// and are asked for the mouse before it; a click on the owner or on an owned window raises the owner with them and
// focuses the owner; `always_on_top` windows stay in front of both; an owned window is never raised on its own.
fn gst_055_owned_windows_stay_in_front_of_their_owner_when_it_is_raised() {
    let mut ui = runtime(
        "[owner]
layout = 'ui/panel.cslayout'
[other]
layout = 'ui/panel.cslayout'
[entry]
layout = 'ui/panel.cslayout'
[overlay]
layout = 'ui/panel.cslayout'
styles = ['always_on_top', 'never_focus']",
    );
    let [owner, other, overlay] =
        ["owner", "other", "overlay"].map(|name| ui.windows.create(name, 0).unwrap());
    let [first, second] = [0, 1].map(|_| ui.windows.instantiate_layout("entry", 0).unwrap());
    assert!(!ui.windows.set_owner(owner, Some(owner)));
    assert!(ui.windows.set_owner(first, Some(owner)));
    assert!(ui.windows.set_owner(second, Some(owner)));
    // One level only.
    assert!(!ui.windows.set_owner(other, Some(first)));
    assert!(!ui.windows.set_owner(owner, Some(other)));
    assert_eq!(ui.windows.owner(second), Some(owner));
    assert_eq!(ui.windows.owner(owner), None);
    for (id, at) in [
        (owner, [100, 100]),
        (first, [160, 100]),
        (second, [160, 200]),
        (other, [500, 100]),
        (overlay, [700, 500]),
    ] {
        ui.windows.move_to(id, at);
    }
    for id in [owner, first, second, other, overlay] {
        assert!(ui.windows.show(id, true));
    }
    assert_eq!(visible(&ui), [overlay, other, second, first, owner]);
    assert_eq!(ui.windows.focused(), Some(other));

    let mut controls = Controls::default();
    let mut press = |ui: &mut UiRuntime, x, y| {
        let hover = UiInput {
            cursor: Some(point(x, y)),
            ..UiInput::default()
        };
        run(ui, &mut controls, hover);
        let frame = run(ui, &mut controls, pressed(x, y));
        run(ui, &mut controls, released(x, y));
        frame.events
    };
    // A press on the owner's own control raises it; its owned windows stay in front of it.
    let events = press(&mut ui, 125, 145);
    assert!(events.contains(&UiEvent::Click {
        node: node(&ui, owner, "front")
    }));
    assert_eq!(visible(&ui), [overlay, second, first, owner, other]);
    assert_eq!(ui.windows.focused(), Some(owner));
    press(&mut ui, 505, 135);
    assert_eq!(visible(&ui), [overlay, other, second, first, owner]);
    // A press where an owned window lies over its owner goes to the owned window, and raises the owner.
    let events = press(&mut ui, 185, 145);
    assert_eq!(
        events,
        [UiEvent::Click {
            node: node(&ui, first, "front")
        }]
    );
    assert_eq!(visible(&ui), [overlay, second, first, owner, other]);
    assert_eq!(ui.windows.focused(), Some(owner));
    let events = press(&mut ui, 185, 245);
    assert_eq!(
        events,
        [UiEvent::Click {
            node: node(&ui, second, "front")
        }]
    );
    assert_eq!(visible(&ui), [overlay, second, first, owner, other]);
    // Nothing raises an owned window on its own.
    ui.windows.focus(other);
    ui.windows.bring_to_front(&[first]);
    assert_eq!(visible(&ui), [overlay, other, second, first, owner]);
    // Released, a window stacks on its own again; dropping the owner releases the rest.
    assert!(ui.windows.set_owner(second, None));
    ui.windows.bring_to_front(&[owner]);
    assert_eq!(visible(&ui), [overlay, first, owner, other, second]);
    assert!(ui.windows.drop_window(owner));
    assert_eq!(ui.windows.owner(first), None);
    ui.windows.bring_to_front(&[other]);
    assert_eq!(visible(&ui), [overlay, other, first, second]);
}

// UIS-020 (Q-2059): a window asked as a child of another passes a frame in which nothing in it acts on to that window
// (a press on its background included), and stays in front of it when the click raises it; its own controls still
// act first. Without the link, the window in front takes the mouse as usual.
#[test]
fn t_uis_020_a_mouse_child_passes_what_it_does_not_act_on_to_its_parent() {
    let mut ui = runtime(
        "[frame]
layout = 'ui/panel.cslayout'
[page]
layout = 'ui/box.cslayout'",
    );
    let frame = ui.windows.create("frame", 0).unwrap();
    let page = ui.windows.create("page", 0).unwrap();
    for id in [frame, page] {
        ui.windows.move_to(id, [200, 200]);
        assert!(ui.windows.show(id, true));
    }
    assert_eq!(visible(&ui), [page, frame]);
    let mut controls = Controls::default();
    let mut press = |ui: &mut UiRuntime, x, y| {
        let hover = UiInput {
            cursor: Some(point(x, y)),
            ..UiInput::default()
        };
        run(ui, &mut controls, hover);
        let frame = run(ui, &mut controls, pressed(x, y));
        assert!(frame.mouse_used);
        run(ui, &mut controls, released(x, y));
        frame.events
    };
    // The frame's `front` button lies under the page's background.
    let front = UiEvent::Click {
        node: node(&ui, frame, "front"),
    };
    assert!(
        !press(&mut ui, 212, 256).contains(&front),
        "the page in front takes the mouse"
    );

    ui.windows.set_mouse_parent(page, Some(frame));
    assert!(
        press(&mut ui, 212, 256).contains(&front),
        "the click goes on to the frame"
    );
    assert_eq!(
        visible(&ui),
        [page, frame],
        "the page stays in front of the raised frame"
    );
    assert_eq!(ui.windows.focused(), Some(frame));
    // The page's own button acts first and the frame gets nothing.
    let events = press(&mut ui, 228, 265);
    assert!(events.contains(&UiEvent::Click {
        node: node(&ui, page, "ok")
    }));
    assert!(!events.contains(&front));
    assert_eq!(visible(&ui), [page, frame]);
    // With the frame hidden the page takes the mouse alone again.
    ui.windows.hide(frame);
    assert!(!press(&mut ui, 212, 256).contains(&front));
}
