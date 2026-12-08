#![allow(clippy::unwrap_used)]

use std::{cell::RefCell, rc::Rc, time::Duration};

use cs_formats::layout::{self, Rect, TextValue, registry};
use cs_platform::input::{KeyCode, KeyLocation, PhysicalKey, WheelSource, WheelSteps};
use cs_ui::{
    BoxAnswer, CursorShape, ImePurpose, NodeId, UiBehaviour, UiEvent, UiFrame, UiFrameTime, UiOverlay,
    UiPlatform, UiRuntime,
    cursor::{CursorMode, CursorState},
    draw::{UiBlendFactor, UiDrawList, UiFilter, UiQuad, UiTexture},
    input::{
        ButtonState, CursorPosition, InputEvent, InputSampler, KeyEvent, KeyboardEvent, LogicalKey,
        MouseButton, MouseButtonState, NamedKey, TextEvent, UiInput,
    },
    message_box::{BoxControls, BoxRequest, BoxStyle},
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
