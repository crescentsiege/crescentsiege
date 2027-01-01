#![allow(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

use std::{collections::HashMap, time::Duration};

use cs_formats::{
    font::roles,
    layout::{self, Rect, TextValue, registry},
};
use cs_ui::{
    BoxAnswer, CursorShape, ImePurpose, NodeId, UiBehaviour, UiEvent, UiPlatform, UiRuntime,
    controls::{ControlSettings, ControlState, Controls, image, list::Row},
    draw::{GlyphAtlasId, GlyphAtlasUpdate, UiDrawList, UiTexture},
    input::{CursorPosition, InputSampler, MouseButtonState, UiInput},
    message_box::{BoxControls, BoxRequest, BoxStyle},
    placement::UiScale,
    text::TextEngine,
    tree::{ButtonVisual, RuntimeDraw, UiTree},
    windows::{WindowId, WindowManager},
};

const HEADER: &str = r#"
format = 1
design_size = [200, 120]
[root]
kind = "window"
rect = [0, 0, 200, 120]
"#;

struct Platform;

impl UiPlatform for Platform {
    fn set_ime_allowed(&mut self, _: bool) {}
    fn set_ime_purpose(&mut self, _: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _: Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _: &str) {}
    fn set_cursor_shape(&mut self, _: CursorShape) {}
}

struct Fixture {
    controls: Controls,
    ui: UiRuntime,
    id: WindowId,
    canvas: Canvas,
}

impl Fixture {
    fn new(children: &str) -> Self {
        Self::with_copy_order(children, false)
    }

    fn with_copy_order(children: &str, reverse: bool) -> Self {
        Self::build(children, reverse, None)
    }

    /// A panel and a registered message box layout (UIS-051).
    fn with_box(children: &str, message_box: &str) -> Self {
        Self::build(children, false, Some(message_box))
    }

    fn build(children: &str, reverse: bool, message_box: Option<&str>) -> Self {
        let layout = layout::read(format!("{HEADER}{children}").as_bytes()).unwrap();
        let mut entries = "[panel]\nlayout = 'ui/panel.cslayout'\n".to_owned();
        if message_box.is_some() {
            entries.push_str("[message_box]\nlayout = 'ui/box.cslayout'\nplace = 'file'\n");
        }
        let registry = registry::read(entries.as_bytes()).unwrap();
        let mut windows = WindowManager::new(registry, [200, 120], UiScale::default())
            .unwrap()
            .with_copy_reverses_children(reverse);
        windows.insert_layout("ui/panel.cslayout".into(), layout);
        if let Some(source) = message_box {
            windows.insert_layout("ui/box.cslayout".into(), layout::read(source.as_bytes()).unwrap());
        }
        let id = windows.create("panel", 0).unwrap();
        assert!(windows.show(id, true));

        let roles = roles::read(
            br#"
[roles.ui]
regular = "fonts/test.ttf"
size_basis = "cell"
mode = "crisp"
shaping = "plain"
[roles.shadow]
regular = "fonts/test.ttf"
size_basis = "cell"
mode = "crisp"
shaping = "plain"
shadow = { colour = 0xff010203, offset = [4, 0] }
"#,
        )
        .unwrap();
        let font = test_font();
        let text = TextEngine::new(roles, |_| Some(font.clone().into())).unwrap();
        let mut controls = Controls::new(text, ControlSettings::default());
        controls.record_text(true);
        controls.set_strings(|id| (id.as_str() == "ui.sample").then(|| "AB".into()));
        Self {
            ui: UiRuntime::new(windows, InputSampler::new(Duration::from_millis(250), 5)),
            id,
            controls,
            canvas: Canvas::default(),
        }
    }

    fn tree(&mut self) -> &mut UiTree {
        &mut self.ui.windows.window_mut(self.id).unwrap().tree
    }

    fn find(&mut self, path: &str) -> NodeId {
        self.tree().find(path.split('/')).unwrap()
    }

    fn step(&mut self, [x, y]: [f64; 2], dt: f64, left: MouseButtonState) -> Vec<UiEvent> {
        self.input(
            UiInput {
                cursor: Some(CursorPosition { x, y }),
                left,
                ..UiInput::default()
            },
            dt,
        )
    }

    fn input(&mut self, input: UiInput, dt: f64) -> Vec<UiEvent> {
        self.ui
            .frame_sampled(
                input,
                Duration::from_secs_f64(dt),
                &mut Platform,
                &mut self.controls,
            )
            .events
    }

    fn draw(&mut self) -> UiDrawList {
        let mut list = UiDrawList::default();
        self.ui.draw(&mut self.controls, &mut list);
        self.canvas.apply_atlases(&list);
        list
    }
}

fn press() -> MouseButtonState {
    MouseButtonState {
        press: true,
        held: true,
        ..Default::default()
    }
}
fn hold() -> MouseButtonState {
    MouseButtonState {
        held: true,
        ..Default::default()
    }
}
fn release() -> MouseButtonState {
    MouseButtonState {
        release: true,
        ..Default::default()
    }
}

fn sound(asset: &str) -> UiEvent {
    UiEvent::PlaySound { asset: asset.into() }
}

fn image_node(path: &str, id: &str, rect: Rect, role: u32, asset: &str) -> String {
    format!(
        "[[{path}]]\nkind = 'image'\nid = '{id}'\nrect = {rect:?}\nrole = {role}\ntexture = 'ui/{asset}.png'\nuv = [0, 0, 8, 8]\n"
    )
}

#[test] // T-UIS-02: hover, down, repeat, release, toggle, blink and disabled pixels.
fn t_uis_011_button_edges_and_visuals() {
    let mut source = r#"
[[root.children]]
kind = "button"
id = "button"
rect = [10, 10, 18, 18]
hit = [9, 9, 19, 19]
mode = "toggle"
sounds = { hover = "sound/hover.ogg", click = "sound/click.ogg" }
"#
    .to_owned();
    for (role, asset) in ["red", "green", "blue", "grey"].into_iter().enumerate() {
        source.push_str(&image_node(
            "root.children.children",
            asset,
            [0, 0, 8, 8],
            role as u32,
            asset,
        ));
    }
    let mut ui = Fixture::new(&source);
    let id = ui.find("button");
    let list = ui.draw();
    ui.canvas
        .assert_image(&list, [10, 10], &["RRRR", "RRRR", "RRRR", "RRRR"]);

    for edge in [[9.0, 19.0], [19.0, 9.0]] {
        assert!(
            ui.step(edge, 0.0, press())
                .iter()
                .all(|event| !matches!(event, UiEvent::Down { .. }))
        );
        assert!(
            ui.step(edge, 0.0, release())
                .iter()
                .all(|event| !matches!(event, UiEvent::Click { .. }))
        );
    }
    let over = [9.0, 18.0];
    assert!(
        ui.step(over, 0.0, Default::default())
            .contains(&sound("sound/hover.ogg"))
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [12, 12]), BLUE);
    assert_eq!(
        ui.step(over, 0.0, press()),
        [sound("sound/click.ogg"), UiEvent::Down { node: id }]
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [12, 12]), GREEN);
    // Held inside it repeats; a leave would end the press (Q-2502).
    assert!(ui.step(over, 0.49, hold()).is_empty());
    assert_eq!(ui.step(over, 0.01, hold()), [UiEvent::Repeat { node: id }]);
    assert_eq!(ui.step(over, 0.0, hold()), [UiEvent::Repeat { node: id }]);
    assert_eq!(
        ui.step(over, 0.0, release()),
        [
            UiEvent::Toggled {
                node: id,
                checked: true
            },
            UiEvent::Click { node: id },
        ]
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [12, 12]), GREEN);

    ui.tree().node_mut(id).unwrap().button_visual = ButtonVisual::Blinking;
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [12, 12]), BLUE);
    ui.step(over, 0.5, Default::default());
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [12, 12]), GREEN);
    let window = ui.id;
    ui.ui.windows.hide_immediately(window);
    ui.ui.windows.show(window, true);
    assert_eq!(ui.tree().node(id).unwrap().button_visual, ButtonVisual::Blinking);

    ui.tree().node_mut(id).unwrap().button_visual = ButtonVisual::Disabled;
    assert!(ui.step(over, 1.0, press()).is_empty());
    assert!(ui.step(over, 0.1, release()).is_empty());
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [12, 12]), GREY);
}

#[test] // LAY-020: a role means something only under the parent kinds of section 2; elsewhere it is a tag.
fn lay_020_roles_matter_only_under_the_parents_that_define_them() {
    let mut source = r#"
[[root.children]]
kind = "static"
id = "plain"
rect = [0, 0, 8, 8]
"#
    .to_owned();
    // Role 1 is a button's pressed image, but under a static it is a free tag and always draws.
    source.push_str(&image_node(
        "root.children.children",
        "tagged",
        [0, 0, 8, 8],
        1,
        "red",
    ));
    source.push_str("[[root.children]]\nkind = 'button'\nid = 'button'\nrect = [20, 0, 28, 8]\n");
    for (role, (id, asset)) in [("normal", "blue"), ("pressed", "red")].into_iter().enumerate() {
        source.push_str(&image_node(
            "root.children.children",
            id,
            [0, 0, 8, 8],
            role as u32,
            asset,
        ));
    }
    let mut ui = Fixture::new(&source);
    let list = ui.draw();
    ui.canvas.assert_image(&list, [0, 0], &["RRRR", "RRRR"]);
    ui.canvas.assert_image(&list, [20, 0], &["BBBB", "BBBB"]);
}

#[test] // LAY-021: a child is placed relative to its parent and is not clipped by it.
fn lay_021_children_draw_outside_their_parent() {
    let mut source = r#"
[[root.children]]
kind = "static"
id = "parent"
rect = [10, 10, 14, 14]
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "wide",
        [-4, -4, 12, 12],
        0,
        "red",
    ));
    let mut ui = Fixture::new(&source);
    let list = ui.draw();
    ui.canvas
        .assert_image(&list, [5, 5], &["......", ".RRRRR", ".RRRRR"]);
    ui.canvas.assert_image(&list, [20, 20], &["RR.", "RR.", "..."]);
}

#[test] // LAY-022: one quad over `rect` with the texel `uv` rectangle; no texture draws nothing.
fn lay_022_an_image_is_one_quad_over_its_rect_and_without_a_texture_draws_nothing() {
    let source = r#"
[[root.children]]
kind = "image"
id = "textured"
rect = [2, 3, 10, 7]
texture = "ui/red.png"
uv = [-4, 0, 12, 8]
[[root.children]]
kind = "image"
id = "blank"
rect = [20, 0, 30, 10]
"#;
    let mut ui = Fixture::new(source);
    let list = ui.draw();
    assert_eq!(list.quads.len(), 1, "{:?}", list.quads);
    let quad = &list.quads[0];
    assert_eq!(quad.texture, UiTexture::Asset("ui/red.png".into()));
    assert_eq!(quad.rect, [2.0, 3.0, 10.0, 7.0]);
    assert_eq!(quad.uv, [-4.0, 0.0, 12.0, 8.0]);
    ui.canvas.assert_image(&list, [19, 0], &["..."]);
}

#[test] // T-UIS-02: static sound, area press, image animation/play-once and adjusted frame rects.
fn t_uis_02_clicks_and_image_frames() {
    let mut source = r#"
[[root.children]]
kind = "static"
id = "static"
rect = [0, 0, 12, 12]
sounds = { click = "sound/click.ogg" }
[[root.children.children]]
kind = "text"
id = "label"
rect = [0, 0, 12, 12]
font = { role = "ui", size = 9 }
text = "ui.sample"
[[root.children]]
kind = "area"
id = "area"
area_kind = 7
rect = [13, 0, 25, 12]
[[root.children]]
kind = "image"
id = "animated"
rect = [50, 10, 58, 18]
animated = true
fps = 2
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "first",
        [0, 0, 8, 8],
        0,
        "red",
    ));
    source.push_str(&image_node(
        "root.children.children",
        "last",
        [0, 0, 8, 8],
        0,
        "blue",
    ));
    let mut ui = Fixture::new(&source);
    let static_id = ui.find("static");
    let area = ui.find("area");
    let animated = ui.find("animated");
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [51, 11]), RED);
    let events = ui.step([2.0, 2.0], 0.5, press());
    assert!(events.starts_with(&[sound("sound/click.ogg"), UiEvent::Click { node: static_id }]));
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [51, 11]), BLUE);
    assert_eq!(
        ui.step([13.0, 12.0], 0.5, press()),
        [UiEvent::Click { node: area }]
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [51, 11]), RED);

    image::set_rect(ui.tree(), animated, [70, 10, 74, 14]);
    let ControlState::Image(image) = &mut ui.tree().node_mut(animated).unwrap().control else {
        unreachable!()
    };
    image.restart(true);
    ui.step([0.0, 0.0], 1.5, Default::default());
    let list = ui.draw();
    ui.canvas.assert_image(
        &list,
        [69, 9],
        &["......", ".BBBB.", ".BBBB.", ".BBBB.", ".BBBB.", "......"],
    );
}

#[test] // T-UIS-02: both slider formulae, page steps, drag beyond the track, progress and UV cropping.
fn t_uis_02_progress_and_sliders() {
    let mut source = r#"
[[root.children]]
kind = "slider"
id = "slider"
rect = [10, 10, 50, 18]
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "track",
        [0, 0, 40, 8],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children",
        "thumb",
        [0, 0, 8, 8],
        1,
        "green",
    ));
    for (i, direction) in ["right", "left", "down", "up"].into_iter().enumerate() {
        let x = 10 + i * 10;
        source.push_str(&format!("\n[[root.children]]\nkind = 'progress'\nid = '{direction}'\nrect = [{x}, 30, {}, 38]\ndirection = '{direction}'\n", x + 8));
        source.push_str(&image_node(
            "root.children.children",
            "back",
            [0, 0, 8, 8],
            0,
            "grey",
        ));
        source.push_str(&image_node(
            "root.children.children",
            "fill",
            [0, 0, 8, 8],
            1,
            "striped",
        ));
    }
    let mut ui = Fixture::new(&source);
    let slider = ui.find("slider");
    let ControlState::Slider(state) = &mut ui.tree().node_mut(slider).unwrap().control else {
        unreachable!()
    };
    state.set(10, 30, 10);
    for direction in ["right", "left", "down", "up"] {
        let id = ui.find(direction);
        let ControlState::Progress(state) = &mut ui.tree().node_mut(id).unwrap().control else {
            unreachable!()
        };
        state.set(10, 30, 10);
        state.move_to(30, 20.0, 0.25);
    }
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [10, 12]), GREEN);
    ui.controls.settings.slider_classic_offset = true;
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [10, 12]), GREY);
    assert_eq!(ui.canvas.pixel(&list, [26, 12]), GREEN);
    assert!(
        ui.step([28.0, 12.0], 0.10, press())
            .iter()
            .all(|event| !matches!(event, UiEvent::ValueChanged { .. }))
    );
    assert_eq!(
        ui.step([90.0, 12.0], 0.25, hold()),
        [UiEvent::ValueChanged {
            node: slider,
            value: 30
        }]
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [58, 12]), GREEN);
    assert!(ui.step([90.0, 12.0], 0.40, release()).is_empty());
    let list = ui.draw();
    let crops: Vec<_> = list
        .quads
        .iter()
        .filter_map(|quad| {
            (quad.texture == UiTexture::Asset("ui/striped.png".into())).then_some((quad.rect, quad.uv))
        })
        .collect();
    assert_eq!(
        crops,
        [
            ([10.0, 30.0, 14.0, 38.0], [0.0, 0.0, 4.0, 8.0]),
            ([24.0, 30.0, 28.0, 38.0], [4.0, 0.0, 8.0, 8.0]),
            ([30.0, 30.0, 38.0, 34.0], [0.0, 0.0, 8.0, 4.0]),
            ([40.0, 34.0, 48.0, 38.0], [0.0, 4.0, 8.0, 8.0])
        ]
    );
    ui.canvas.assert_image(&list, [10, 30], &["RRBBgggg", "RRBBgggg"]);
    ui.canvas.assert_image(&list, [20, 30], &["ggggRRBB", "ggggRRBB"]);
    assert_eq!(
        ui.step([15.0, 12.0], 0.0, press()),
        [UiEvent::ValueChanged {
            node: slider,
            value: 28
        }]
    );
}

/// A progress control `bar` at [10, 30, 26, 38] filling right: a grey background, a blue fill, and with `trail` a red
/// trail image authored after the fill and narrower than the control (UIS-036, Q-2514).
fn trail_bar(trail: Option<Rect>) -> String {
    let mut source = "[[root.children]]\nkind = 'progress'\nid = 'bar'\nrect = [10, 30, 26, 38]\n".to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "back",
        [0, 0, 16, 8],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children",
        "fill",
        [0, 0, 16, 8],
        1,
        "blue",
    ));
    if let Some(rect) = trail {
        source.push_str(&image_node("root.children.children", "trail", rect, 2, "red"));
    }
    source
}

fn progress_mut<'a>(ui: &'a mut Fixture, path: &str) -> &'a mut cs_ui::controls::progress::Progress {
    let id = ui.find(path);
    let ControlState::Progress(state) = &mut ui.tree().node_mut(id).unwrap().control else {
        unreachable!()
    };
    state
}

fn quads_of(list: &UiDrawList, asset: &str) -> Vec<(usize, [f32; 4], [f32; 4])> {
    let texture = UiTexture::Asset(format!("ui/{asset}.png"));
    list.quads
        .iter()
        .enumerate()
        .filter(|(_, quad)| quad.texture == texture)
        .map(|(index, quad)| (index, quad.rect, quad.uv))
        .collect()
}

// UIS-036 (Q-2514): the trail (role 2) is drawn over the background and under the fill, though authored after the fill;
// it is shortened by its own value from the control's whole rectangle and its own UV rectangle, though authored
// narrower than the control, and it follows the value at the rate the behaviour names.
#[test]
fn uis_036_q2514_the_trail_draws_between_background_and_fill_shortened_by_its_own_value() {
    let mut ui = Fixture::new(&trail_bar(Some([0, 2, 8, 6])));
    let bar = progress_mut(&mut ui, "bar");
    bar.set(0, 100, 100);
    bar.trail_to(50, 50.0);
    assert_eq!((bar.value(), bar.trail()), (50.0, 100.0));
    let list = ui.draw();
    let [back, trail, fill] = ["grey", "red", "blue"].map(|asset| quads_of(&list, asset));
    assert_eq!(
        trail,
        [(trail[0].0, [10.0, 30.0, 26.0, 38.0], [0.0, 0.0, 8.0, 8.0])]
    );
    assert_eq!(
        fill,
        [(fill[0].0, [10.0, 30.0, 18.0, 38.0], [0.0, 0.0, 4.0, 8.0])]
    );
    assert!(
        back[0].0 < trail[0].0 && trail[0].0 < fill[0].0,
        "{back:?} {trail:?} {fill:?}"
    );
    ui.canvas
        .assert_image(&list, [10, 30], &["BBBBBBBBRRRRRRRR", "BBBBBBBBRRRRRRRR"]);

    ui.step([190.0, 110.0], 0.5, MouseButtonState::default());
    let list = ui.draw();
    assert_eq!(
        quads_of(&list, "red")
            .into_iter()
            .map(|(_, rect, uv)| (rect, uv))
            .collect::<Vec<_>>(),
        [([10.0, 30.0, 22.0, 38.0], [0.0, 0.0, 6.0, 8.0])]
    );
    ui.canvas.assert_image(&list, [10, 30], &["BBBBBBBBRRRRgggg"]);

    ui.step([190.0, 110.0], 0.5, MouseButtonState::default());
    let list = ui.draw();
    ui.canvas.assert_image(&list, [10, 30], &["BBBBBBBBgggggggg"]);
    // Up the other way: the fill jumps up and the trail, under it, is hidden until it reaches the value.
    let bar = progress_mut(&mut ui, "bar");
    bar.trail_to(75, 50.0);
    assert_eq!((bar.value(), bar.trail()), (75.0, 50.0));
    let list = ui.draw();
    ui.canvas.assert_image(&list, [10, 30], &["BBBBBBBBBBBBgggg"]);
    assert_eq!(
        quads_of(&list, "red")
            .into_iter()
            .map(|(_, rect, _)| rect)
            .collect::<Vec<_>>(),
        [[10.0, 30.0, 18.0, 38.0]]
    );
}

// UIS-036 (Q-2514): a control without a trail image is unchanged: its fill is shortened from its own rectangle, an
// image of another role keeps its authored place, and a trail rate only sets the value.
#[test]
fn uis_036_q2514_a_progress_without_a_trail_draws_as_before() {
    let mut source =
        trail_bar(None).replace("rect = [0, 0, 16, 8]\nrole = 1", "rect = [2, 0, 10, 8]\nrole = 1");
    source.push_str(&image_node(
        "root.children.children",
        "tag",
        [12, 0, 16, 8],
        3,
        "red",
    ));
    let mut ui = Fixture::new(&source);
    let bar = progress_mut(&mut ui, "bar");
    bar.set(0, 100, 100);
    bar.trail_to(50, 50.0);
    assert_eq!((bar.value(), bar.trail()), (50.0, 100.0));
    let list = ui.draw();
    assert_eq!(list.quads.len(), 3);
    assert_eq!(
        quads_of(&list, "blue")
            .into_iter()
            .map(|(_, rect, uv)| (rect, uv))
            .collect::<Vec<_>>(),
        [([12.0, 30.0, 16.0, 38.0], [0.0, 0.0, 4.0, 8.0])]
    );
    ui.canvas.assert_image(&list, [10, 30], &["ggBBBBggggggRRRR"]);
}

// UIS-037 (Q-2003, Q-2005): at load a track image inset from its slider keeps its layout rectangle, the thumb placed
// along it, and a window move takes it along by the same offset. Once the slider is resized (here the host sets its
// rectangle, as a follow rule moving its top or a stretch does) the track image takes the slider's rectangle in the
// very frame painted next, the thumb placed along it, and keeps taking it, even after a resize back to the layout's
// size. After a frame the track image's node holds that rectangle, its drag rectangle too.
#[test]
fn uis_037_q2003_q2005_the_track_image_takes_the_slider_rectangle_once_the_slider_is_resized() {
    let mut source = "[[root.children]]\nkind = 'slider'\nid = 'wide'\nrect = [10, 10, 50, 18]\n".to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "track",
        [1, 1, 39, 7],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children",
        "thumb",
        [0, 0, 8, 8],
        1,
        "green",
    ));
    source.push_str(
        "[[root.children]]\nkind = 'slider'\nid = 'tall'\nrect = [100, 20, 108, 60]\nvertical = true\n",
    );
    source.push_str(&image_node(
        "root.children.children",
        "track",
        [1, 2, 7, 38],
        0,
        "blue",
    ));
    source.push_str("drag = [1, 2, 7, 38]\n");
    source.push_str(&image_node(
        "root.children.children",
        "thumb",
        [0, 0, 8, 4],
        1,
        "red",
    ));
    source.push_str("[[root.children]]\nkind = 'slider'\nid = 'side'\nrect = [10, 80, 50, 88]\n");
    source.push_str(&image_node(
        "root.children.children",
        "track",
        [1, 1, 39, 7],
        0,
        "side_track",
    ));
    source.push_str(&image_node(
        "root.children.children",
        "thumb",
        [0, 0, 8, 8],
        1,
        "side_thumb",
    ));
    let mut ui = Fixture::new(&source);
    let [wide, tall, side, wide_track, tall_track] =
        ["wide", "tall", "side", "wide/track", "tall/track"].map(|id| ui.find(id));
    // The first frame takes the layout's texture holds.
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    let set = |ui: &mut Fixture, id: NodeId, value: i32| {
        let ControlState::Slider(state) = &mut ui.tree().node_mut(id).unwrap().control else {
            unreachable!()
        };
        state.set(0, 10, value);
    };
    let drawn = |list: &UiDrawList, asset: &str| -> Vec<[f32; 4]> {
        list.quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::Asset(format!("ui/{asset}.png")))
            .map(|quad| quad.rect)
            .collect()
    };
    let placed = |ui: &mut Fixture, id: NodeId| {
        let node = ui.tree().node(id).unwrap();
        (node.rect, node.drag)
    };
    set(&mut ui, wide, 10);
    set(&mut ui, tall, 10);

    // At load: the inset tracks, each thumb at the far end of its inset track.
    let list = ui.draw();
    assert_eq!(drawn(&list, "grey"), [[11.0, 11.0, 49.0, 17.0]]);
    assert_eq!(drawn(&list, "green"), [[41.0, 10.0, 49.0, 18.0]]);
    assert_eq!(drawn(&list, "blue"), [[101.0, 22.0, 107.0, 58.0]]);
    assert_eq!(drawn(&list, "red"), [[100.0, 54.0, 108.0, 58.0]]);
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    assert_eq!(placed(&mut ui, wide_track), ([11, 11, 49, 17], None));
    assert_eq!(
        placed(&mut ui, tall_track),
        ([101, 22, 107, 58], Some([101, 22, 107, 58]))
    );

    // A window move keeps the insets.
    let window = ui.id;
    ui.ui.windows.move_to(window, [30, 40]);
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    let list = ui.draw();
    assert_eq!(drawn(&list, "grey"), [[41.0, 51.0, 79.0, 57.0]]);
    assert_eq!(drawn(&list, "green"), [[71.0, 50.0, 79.0, 58.0]]);
    assert_eq!(drawn(&list, "blue"), [[131.0, 62.0, 137.0, 98.0]]);
    assert_eq!(placed(&mut ui, wide_track), ([41, 51, 79, 57], None));
    ui.ui.windows.move_to(window, [0, 0]);
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    assert_eq!(placed(&mut ui, tall_track).0, [101, 22, 107, 58]);

    // A follow rule moves `tall`'s top up: its track fills it in the next frame painted, before any frame step.
    ui.tree().node_mut(tall).unwrap().rect = [100, 0, 108, 60];
    let list = ui.draw();
    assert_eq!(drawn(&list, "blue"), [[100.0, 0.0, 108.0, 60.0]]);
    assert_eq!(drawn(&list, "red"), [[100.0, 56.0, 108.0, 60.0]]);
    assert_eq!(drawn(&list, "grey"), [[11.0, 11.0, 49.0, 17.0]]);
    set(&mut ui, tall, 0);
    let list = ui.draw();
    assert_eq!(drawn(&list, "red"), [[100.0, 0.0, 108.0, 4.0]]);
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    assert_eq!(
        placed(&mut ui, tall_track),
        ([100, 0, 108, 60], Some([100, 0, 108, 60]))
    );

    // A resize back to the layout's size, the host putting the track image back at its layout rectangle too, keeps
    // the track equal to the slider.
    ui.tree().node_mut(tall).unwrap().rect = [100, 20, 108, 60];
    ui.tree().node_mut(tall_track).unwrap().rect = [101, 22, 107, 58];
    let list = ui.draw();
    assert_eq!(drawn(&list, "blue"), [[100.0, 20.0, 108.0, 60.0]]);
    assert_eq!(drawn(&list, "red"), [[100.0, 20.0, 108.0, 24.0]]);
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    assert_eq!(placed(&mut ui, tall_track).0, [100, 20, 108, 60]);

    // A stretch widens `wide`: the thumb runs along the whole slider, and a press past the layout's track pages.
    ui.tree().node_mut(wide).unwrap().rect = [10, 10, 90, 18];
    let list = ui.draw();
    assert_eq!(drawn(&list, "grey"), [[10.0, 10.0, 90.0, 18.0]]);
    assert_eq!(drawn(&list, "green"), [[82.0, 10.0, 90.0, 18.0]]);
    set(&mut ui, wide, 0);
    let list = ui.draw();
    assert_eq!(drawn(&list, "green"), [[10.0, 10.0, 18.0, 18.0]]);
    assert_eq!(
        ui.step([70.0, 12.0], 0.0, press()),
        [UiEvent::ValueChanged { node: wide, value: 2 }]
    );
    assert!(ui.step([70.0, 12.0], 0.0, release()).is_empty());
    assert_eq!(placed(&mut ui, wide_track), ([10, 10, 90, 18], None));

    // A slider resized while its window is hidden, then back to the layout's size, keeps the track on the slider.
    assert_eq!(drawn(&ui.draw(), "side_track"), [[11.0, 81.0, 49.0, 87.0]]);
    assert!(ui.ui.windows.hide_immediately(window));
    ui.tree().node_mut(side).unwrap().rect = [10, 80, 70, 88];
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());
    ui.tree().node_mut(side).unwrap().rect = [10, 80, 50, 88];
    assert!(ui.ui.windows.show(window, true));
    assert_eq!(drawn(&ui.draw(), "side_track"), [[10.0, 80.0, 50.0, 88.0]]);
}

#[test] // T-UIS-02: wrap, alignment, whole UTF-8 cut, text pointer events and scrollable first line.
fn t_uis_02_text_layout_and_events() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "text"
id = "align"
font = { role = "ui", size = 9 }
colour = 0xff666666
rect = [0, 0, 24, 16]
single_line = true
align = "right"
valign = "bottom"
text = "ui.sample"
[[root.children]]
kind = "text"
id = "cut"
font = { role = "ui", size = 9 }
colour = 0xff666666
rect = [25, 0, 33, 12]
single_line = true
align = "right"
text = { literal = "éA" }
[[root.children]]
kind = "text"
id = "wrap"
font = { role = "ui", size = 9 }
colour = 0xff666666
rect = [0, 20, 16, 46]
line_spacing = 1
text = { literal = "AB CD\nEFGH" }
"#,
    );
    let list = ui.draw();
    let runs = ui.controls.drawn_text();
    assert_eq!(runs[0].bounds, [12.0, 4.0, 24.0, 16.0]);
    assert_eq!(runs[0].control, [0.0, 0.0, 24.0, 16.0]);
    assert_eq!(runs[1].bounds, [25.0, 0.0, 31.0, 12.0]);
    ui.canvas
        .assert_image(&list, [10, 8], &["..gggggggggggg.g", "..gggggggggggg.g"]);
    ui.canvas
        .assert_image(&list, [24, 4], &[".gggggg...", ".gggggg..."]);
    ui.canvas.assert_image(&list, [0, 24], &["gggggggggggg...."]);
    ui.canvas.assert_image(&list, [0, 37], &["gggggggggggg...."]);

    let id = ui.find("wrap");
    let ControlState::Text(state) = &mut ui.tree().node_mut(id).unwrap().control else {
        unreachable!()
    };
    state.first_line = 3;
    let list = ui.draw();
    ui.canvas.assert_image(&list, [0, 24], &["gggggggggggg...."]);
    ui.canvas.assert_image(&list, [0, 37], &["................"]);
    let events = ui.step([2.0, 24.0], 0.0, press());
    assert!(events.contains(&UiEvent::Click { node: id }));
    let events = ui.input(
        UiInput {
            cursor: Some(CursorPosition { x: 2.0, y: 24.0 }),
            left: MouseButtonState {
                double: true,
                ..release()
            },
            right: press(),
            ..UiInput::default()
        },
        0.0,
    );
    assert_eq!(
        events,
        [
            UiEvent::DoubleClick { node: id },
            UiEvent::RightClick { node: id }
        ]
    );
}

#[test] // T-UIS-02 (UIS-021, UIS-030, UIS-033): a label stored after its button reports the click without taking it.
fn t_uis_02_text_over_button_reports_without_acting() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "button"
id = "ok"
rect = [10, 10, 60, 30]
[[root.children]]
kind = "text"
id = "label"
font = { role = "ui", size = 9 }
colour = 0xff000000
rect = [10, 12, 60, 28]
single_line = true
align = "centre"
text = { literal = "O K" }
"#,
    );
    let button = ui.find("ok");
    let label = ui.find("label");
    let over = [30.0, 20.0];
    let events = ui.step(over, 0.0, press());
    assert!(events.contains(&UiEvent::Click { node: label }), "{events:?}");
    assert!(events.contains(&UiEvent::Down { node: button }), "{events:?}");
    let events = ui.step(over, 0.0, release());
    assert!(events.contains(&UiEvent::Click { node: button }), "{events:?}");
}

fn list_state(tree: &mut UiTree, id: NodeId) -> &mut cs_ui::controls::list::List {
    let ControlState::List(state) = &mut tree.node_mut(id).unwrap().control else {
        unreachable!()
    };
    state
}

#[test] // T-UIS-02: rows at the bottom edge, sentinel colour, selection outline, arrows and wheel.
fn t_uis_011_list_row_edges_and_scrollbar() {
    let mut source = r#"
[[root.children]]
kind = "list"
id = "list"
rect = [2, 2, 40, 26]
font = { role = "ui", size = 9 }
row_colour = 0xffff0000
[[root.children.children]]
kind = "scrollbar"
id = "bar"
rect = [30, 0, 38, 24]
vertical = true
[[root.children.children.children]]
kind = "slider"
id = "slider"
rect = [0, 4, 8, 20]
vertical = true
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children.children.children",
        "track",
        [0, 0, 8, 16],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children.children.children",
        "thumb",
        [0, 0, 8, 4],
        1,
        "green",
    ));
    source.push_str(
        r#"
[[root.children.children.children]]
kind = "button"
id = "down"
role = 1
rect = [0, 20, 8, 24]
"#,
    );
    source.push_str(&image_node(
        "root.children.children.children.children",
        "normal",
        [0, 0, 8, 4],
        0,
        "blue",
    ));
    let mut ui = Fixture::new(&source);
    let id = ui.find("list");
    let bar = ui.find("list/bar");
    let down = ui.find("list/bar/down");
    let mut second = Row::new("BB");
    second.colour = 0xff00_00ff;
    second.tooltip = Some(TextValue::Literal("row tooltip".into()));
    list_state(ui.tree(), id).set_rows(vec![Row::new("A"), second, Row::new("CCC")]);
    for edge in [[40.0, 3.0], [4.0, 14.0]] {
        let events = ui.step(edge, 0.0, press());
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, UiEvent::SelectionChanged { .. }))
        );
    }
    let initial = ui.draw();
    assert_eq!(ui.canvas.pixel(&initial, [3, 6]), RED);
    assert_eq!(ui.canvas.pixel(&initial, [3, 18]), WHITE);
    assert_eq!(ui.canvas.pixel(&initial, [33, 23]), BLUE);
    let events = ui.step([4.0, 8.0], 0.0, press());
    assert!(events.contains(&UiEvent::SelectionChanged {
        node: id,
        selected: Some(0)
    }));
    let list = ui.draw();
    ui.canvas
        .assert_image(&list, [2, 2], &["GGGGGG", "G.....", "G.....", "G.....", "GRRRRR"]);

    let events = ui.step([34.0, 23.0], 0.0, press());
    assert!(events.contains(&UiEvent::Down { node: down }));
    assert!(events.contains(&UiEvent::ValueChanged { node: bar, value: 1 }));
    assert_eq!(list_state(ui.tree(), id).first_row(), 1);
    assert!(
        ui.step([34.0, 23.0], 0.5, hold())
            .contains(&UiEvent::ValueChanged { node: bar, value: 2 })
    );
    ui.step([34.0, 23.0], 0.0, release());
    let wheel = |n| UiInput {
        cursor: Some(CursorPosition { x: 4.0, y: 8.0 }),
        wheel: [0.0, n],
        ..UiInput::default()
    };
    ui.input(wheel(0.5), 0.0);
    assert_eq!(list_state(ui.tree(), id).first_row(), 2);
    ui.input(wheel(0.5), 0.0);
    assert_eq!(list_state(ui.tree(), id).first_row(), 1);
    ui.step([4.0, 8.0], 0.0, Default::default());
    assert_eq!(
        ui.ui.windows.tooltip().unwrap().text,
        TextValue::Literal("row tooltip".into())
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [3, 6]), BLUE);
    let double = MouseButtonState {
        double: true,
        ..release()
    };
    assert_eq!(
        ui.step([4.0, 8.0], 0.0, double),
        [UiEvent::RowDoubleClick { node: id, row: 1 }]
    );
    list_state(ui.tree(), id).set_rows(vec![Row::new("A")]);
    list_state(ui.tree(), id).set_selected(None);
    assert_eq!(
        ui.input(wheel(-1.0), 0.0),
        [UiEvent::SelectionChanged {
            node: id,
            selected: Some(0)
        }]
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [33, 23]), WHITE);
}

#[test] // T-IXC-02: a list's second column (IXC-011) and its focus frame's margin (IXC-012).
fn ixc_011_012_list_second_column_and_focus_margin() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "list"
id = "list"
rect = [10, 10, 70, 50]
font = { role = "ui", size = 9 }
row_colour = 0xffff0000
"#,
    );
    let id = ui.find("list");
    let state = list_state(ui.tree(), id);
    state.set_rows(vec![Row::new("A"), Row::new("A")]);
    state.set_row_notes(vec![String::new(), "B".into()]);
    state.focus_outline = Some(GREEN);
    state.focus_margin = Some(-3);
    let list = ui.draw();
    // The first column starts at the list's left; the note starts at the row's middle (x 40).
    assert_eq!(ui.canvas.pixel(&list, [11, 14]), RED);
    let y = (21..48)
        .find(|&y| ui.canvas.pixel(&list, [11, y]) == RED)
        .expect("second row drawn");
    assert_eq!(ui.canvas.pixel(&list, [41, y]), RED);
    assert_eq!(ui.canvas.pixel(&list, [41, 14]), WHITE);
    assert_eq!(ui.canvas.pixel(&list, [25, y]), WHITE);
    // The focus frame lies 3 px inside the rectangle; the default lies 2 px outside.
    assert_eq!(ui.canvas.pixel(&list, [13, 20]), GREEN);
    assert_eq!(ui.canvas.pixel(&list, [8, 20]), WHITE);
    let state = list_state(ui.tree(), id);
    state.focus_margin = None;
    state.set_rows(vec![Row::new("A"), Row::new("A")]);
    assert!(state.row_notes().is_empty());
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [8, 20]), GREEN);
    assert_eq!(ui.canvas.pixel(&list, [41, y]), WHITE);
}

/// The glyph quads of a draw list: their colours and left edges, in drawing order.
fn glyphs(list: &UiDrawList) -> Vec<(u32, f32)> {
    list.quads
        .iter()
        .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
        .map(|quad| (quad.colour, quad.rect[0]))
        .collect()
}

#[test] // UIS-035 (IWN-083A, Q-2597): a row drawn as spans: each in its colour, one after another, the whole line aligned.
fn iwn_083a_q2597_list_row_spans_draw_in_their_colours_left_and_centred() {
    use cs_formats::layout::{Font, HorizontalAlign};
    use cs_ui::controls::list::RowSpan;
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "list"
id = "list"
rect = [10, 10, 190, 50]
font = { role = "ui", size = 9 }
row_colour = 0xffff0000
"#,
    );
    let id = ui.find("list");
    list_state(ui.tree(), id).set_rows(vec![Row::new("ABA")]);
    let plain = glyphs(&ui.draw());
    assert_eq!(
        plain.iter().map(|(colour, _)| *colour).collect::<Vec<_>>(),
        [RED; 3]
    );
    let span = |text: &str, colour| RowSpan {
        text: text.into(),
        colour,
    };
    let spans = vec![vec![
        span("A", Some(GREEN)),
        span("B", None),
        span("A", Some(BLUE)),
    ]];
    let state = list_state(ui.tree(), id);
    state.set_rows(vec![Row::new("ABA")]);
    state.set_row_spans(spans);
    let left = glyphs(&ui.draw());
    // The spans sit where the plain row's characters do, each in its colour (none: the row's).
    assert_eq!(
        left.iter().map(|(colour, _)| *colour).collect::<Vec<_>>(),
        [GREEN, RED, BLUE]
    );
    for ((_, x), (_, at)) in left.iter().zip(&plain) {
        assert!((x - at).abs() <= 1.0, "{x} is not at {at}");
    }
    // Centred, the whole line moves by half the room the three spans leave.
    let font = Font {
        role: "ui".into(),
        size: 9.0,
        bold: false,
        italic: false,
    };
    let width = cs_ui::text::TextMetrics::measure(ui.controls.text_metrics(), &font, 1.0, "ABA").width;
    let shift = ((180.0 - width) / 2.0).floor();
    list_state(ui.tree(), id).align = HorizontalAlign::Centre;
    let centred = glyphs(&ui.draw());
    assert_eq!(
        centred.iter().map(|(colour, _)| *colour).collect::<Vec<_>>(),
        [GREEN, RED, BLUE]
    );
    for ((_, x), (_, at)) in centred.iter().zip(&left) {
        assert!((x - at - shift).abs() <= 1.0, "{x} is {shift} right of {at}");
    }
    // New rows clear the spans: the plain row draws as before.
    let state = list_state(ui.tree(), id);
    state.align = HorizontalAlign::Left;
    state.set_rows(vec![Row::new("ABA")]);
    assert!(state.row_spans().is_empty());
    assert_eq!(glyphs(&ui.draw()), plain);
}

#[test] // T-UIS-02: clipping, row placement, expansion and selection in a tree.
fn t_uis_02_tree_controls() {
    let mut source = r#"
[[root.children]]
kind = "tree"
id = "tree"
rect = [5, 20, 75, 47]
[[root.children.children]]
kind = "tree_node"
id = "parent"
rect = [0, 0, 70, 12]
[[root.children.children.children]]
kind = "tree_node"
id = "child"
rect = [0, 0, 60, 12]
"#
    .to_owned();
    for (role, asset) in ["red", "blue"].into_iter().enumerate() {
        source.push_str(&format!("\n[[root.children.children.children]]\nkind='button'\nid='{asset}'\nrole={role}\nrect=[0,0,4,8]\n"));
        source.push_str(&image_node(
            "root.children.children.children.children",
            "normal",
            [0, 0, 4, 8],
            0,
            asset,
        ));
    }
    let mut ui = Fixture::new(&source);
    let tree = ui.find("tree");
    let parent = ui.find("tree/parent");
    let child = ui.find("tree/parent/child");
    ui.tree().node_mut(parent).unwrap().text = Some("AA".into());
    ui.tree().node_mut(child).unwrap().text = Some("BB".into());
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [5, 20]), RED);
    assert_eq!(ui.canvas.pixel(&list, [25, 40]), WHITE);
    ui.step([6.0, 21.0], 0.0, press());
    assert!(
        ui.step([6.0, 21.0], 0.0, release())
            .contains(&UiEvent::TreeExpanded {
                node: parent,
                expanded: true
            })
    );
    assert_eq!(
        ui.step([27.0, 40.0], 0.0, press()),
        [UiEvent::TreeSelected {
            node: tree,
            selected: child
        }]
    );
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [5, 20]), BLUE);
    assert_eq!(ui.canvas.pixel(&list, [25, 40]), 0xff77_77ff);
    let ControlState::Tree(state) = &mut ui.tree().node_mut(tree).unwrap().control else {
        unreachable!()
    };
    state.scroll = 8;
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [5, 16]), WHITE);
    assert_eq!(ui.canvas.pixel(&list, [5, 17]), BLUE);
}

#[test]
fn t_nqp_06_tree_leaf_toggle_draws_and_takes_clicks() {
    let mut ui = Fixture::new(&format!(
        r#"
[[root.children]]
kind="tree"
id="tree"
rect=[10,20,100,90]
[[root.children.children]]
kind="tree_node"
id="leaf"
rect=[0,0,80,16]
[[root.children.children.children]]
kind="button"
mode="toggle"
id="check"
rect=[0,0,12,12]
{}"#,
        image_node(
            "root.children.children.children.children",
            "face",
            [0, 0, 12, 12],
            0,
            "red"
        )
    ));
    let check = ui.find("tree/leaf/check");
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [11, 21]), RED);
    ui.step([11.0, 21.0], 0.0, press());
    let events = ui.step([11.0, 21.0], 0.0, release());
    assert!(events.contains(&UiEvent::Toggled {
        node: check,
        checked: true
    }));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, UiEvent::TreeExpanded { .. }))
    );
}

#[test] // NQP-048 (Q-1807), UIS-039: run-time row metrics and a row's trailing button.
fn t_nqp_048_tree_row_metrics_and_trailing_button() {
    let mut source = r#"
[[root.children]]
kind = "tree"
id = "tree"
rect = [5, 10, 195, 115]
[[root.children.children]]
kind = "tree_node"
id = "head"
rect = [0, 0, 0, 0]
[[root.children.children.children]]
kind = "tree_node"
id = "leaf"
rect = [0, 0, 0, 0]
[[root.children.children.children.children]]
kind = "button"
mode = "toggle"
id = "tick"
rect = [100, 0, 117, 17]
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children.children.children.children",
        "normal",
        [0, 0, 17, 17],
        0,
        "green",
    ));
    source.push_str("\n[[root.children.children.children]]\nkind='tree_node'\nid='next'\nrect=[0,0,0,0]\n");
    for (role, asset) in ["blue", "red"].into_iter().enumerate() {
        source.push_str(&format!(
            "\n[[root.children.children.children]]\nkind='button'\nid='{asset}'\nrole={role}\nrect=[0,0,23,23]\n"
        ));
        source.push_str(&image_node(
            "root.children.children.children.children",
            "normal",
            [0, 0, 23, 23],
            0,
            asset,
        ));
    }
    let mut ui = Fixture::new(&source);
    let tree = ui.find("tree");
    let [head, leaf, next, tick] = [
        "tree/head",
        "tree/head/leaf",
        "tree/head/next",
        "tree/head/leaf/tick",
    ]
    .map(|path| ui.find(path));
    for node in [head, leaf, next] {
        ui.tree().node_mut(node).unwrap().text = Some("AA".into());
    }
    if let ControlState::Tree(state) = &mut ui.tree().node_mut(tree).unwrap().control {
        state.metrics = cs_ui::controls::tree::RowMetrics {
            min_pitch: 23,
            button_gap: 3,
            item_gap: 3,
            aligned_text: true,
        };
    }
    if let ControlState::TreeNode(state) = &mut ui.tree().node_mut(head).unwrap().control {
        state.expanded = true;
    }
    if let ControlState::TreeNode(state) = &mut ui.tree().node_mut(leaf).unwrap().control {
        state.trailing = Some(tick);
    }
    let window = ui.ui.windows.window(ui.id).unwrap();
    let rows = ui.controls.tree_rows(&window.tree, tree);
    let tops: Vec<_> = rows.iter().map(|row| (row.node, row.hit[1])).collect();
    assert_eq!(tops, [(head, 10), (leaf, 36), (next, 62)]);
    // Q-2190: the first row starts the item gap (3 px) right of the tree. The expanded node's role-1 button at its
    // left, its text 3 px right of it.
    assert_eq!(rows[0].text, [34, 10]);
    assert_eq!(rows[0].button.map(|(_, rect)| rect), Some([8, 10, 31, 33]));
    // The trailing button sits at its rectangle relative to the row's text and moves no text.
    assert_eq!(rows[1].button, None);
    assert_eq!(rows[1].text, [28, 36]);
    assert_eq!(rows[1].trailing, Some((tick, [128, 36, 145, 53])));
    let list = ui.draw();
    assert_eq!(ui.canvas.pixel(&list, [9, 11]), RED);
    assert_eq!(ui.canvas.pixel(&list, [129, 37]), GREEN);
    ui.step([133.0, 44.0], 0.0, press());
    let events = ui.step([133.0, 44.0], 0.0, release());
    assert!(events.contains(&UiEvent::Toggled {
        node: tick,
        checked: true
    }));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, UiEvent::TreeExpanded { .. } | UiEvent::TreeSelected { .. }))
    );
}

#[test] // T-SET-07 (SET-052): buttons placed directly in a tree draw and receive input.
fn t_set_07_tree_can_host_a_page_button() {
    let source = r#"
[[root.children]]
kind = "tree"
id = "tree"
rect = [10, 20, 85, 80]
[[root.children.children]]
kind = "button"
id = "sample"
rect = [0, 0, 8, 8]
hidden = true
"#;
    let image = image_node(
        "root.children.children.children",
        "normal",
        [0, 0, 8, 8],
        0,
        "red",
    );
    let mut ui = Fixture::new(&format!("{source}{image}"));
    let template = ui.find("tree/sample");
    let copy = ui
        .tree()
        .copy_subtree_after(template, template, [20, 15])
        .unwrap();
    let draw = ui.draw();
    assert_eq!(ui.canvas.pixel(&draw, [31, 36]), RED);
    assert_eq!(ui.canvas.pixel(&draw, [11, 21]), WHITE);
    ui.step([31.0, 36.0], 0.0, press());
    assert!(
        ui.step([31.0, 36.0], 0.0, release())
            .contains(&UiEvent::Click { node: copy })
    );
    ui.tree().remove_subtree(copy);
    let draw = ui.draw();
    assert_eq!(ui.canvas.pixel(&draw, [31, 36]), WHITE);
}

#[test] // T-UIS-01 and T-UIS-02 (UIS-028): copied labels draw and hit-test in opposite orders.
fn copied_button_text_draw_and_hit_order() {
    // Record the manager's pointer dispatch to labels, which Controls treats as decoration in buttons.
    struct LabelHits;

    impl UiBehaviour for LabelHits {
        fn mouse(
            &mut self,
            tree: &mut UiTree,
            node: NodeId,
            input: &UiInput,
            events: &mut Vec<UiEvent>,
        ) -> bool {
            if input.left.press
                && let Some(point) = input.cursor
                && tree.node(node).is_some_and(|node| {
                    matches!(node.kind, layout::NodeKind::Text(_)) && node.hit_test(point)
                })
            {
                events.push(UiEvent::Click { node });
            }
            false
        }
    }

    const BUTTON: &str = r#"
[[root.children]]
kind = "button"
id = "button"
rect = [10, 10, 30, 30]
[[root.children.children]]
kind = "text"
id = "red"
rect = [0, 0, 20, 20]
colour = 0xffff0000
font = { role = "ui", size = 9 }
text = { literal = "A" }
tooltip = { literal = "Red label" }
[[root.children.children]]
kind = "text"
id = "blue"
rect = [0, 0, 20, 20]
colour = 0xff0000ff
font = { role = "ui", size = 9 }
text = { literal = "A" }
tooltip = { literal = "Blue label" }
"#;
    for reverse in [false, true] {
        let mut ui = Fixture::with_copy_order(BUTTON, reverse);
        let button = ui.find("button");
        let copy = ui.tree().copy_subtree_after(button, button, [50, 10]).unwrap();

        let window_copy = ui.ui.windows.instantiate_copy("panel", 0).unwrap();
        assert!(ui.ui.windows.show(window_copy, true));
        ui.ui.windows.move_to(window_copy, [0, 60]);

        let mut expected_copy = [RED, BLUE];
        if reverse {
            expected_copy.reverse();
        }
        let draw = ui.draw();
        assert_eq!(
            draw.quads.iter().map(|quad| quad.colour).collect::<Vec<_>>(),
            [[RED, BLUE], expected_copy, expected_copy].concat()
        );

        let window_button = ui
            .ui
            .windows
            .window(window_copy)
            .unwrap()
            .tree
            .find(["button"])
            .unwrap();
        for (window, button, [x, y], reversed) in [
            (ui.id, button, [12.0, 12.0], false),
            (ui.id, copy, [52.0, 12.0], reverse),
            (window_copy, window_button, [12.0, 72.0], reverse),
        ] {
            let tree = &ui.ui.windows.window(window).unwrap().tree;
            let mut labels = ["blue", "red"].map(|label| tree.find_from(button, [label]).unwrap());
            if reversed {
                labels.reverse();
            }
            ui.ui.windows.focus(window);
            let input = UiInput {
                cursor: Some(CursorPosition { x, y }),
                left: press(),
                ..UiInput::default()
            };
            let frame = ui
                .ui
                .frame_sampled(input, Duration::ZERO, &mut Platform, &mut LabelHits);
            assert_eq!(frame.events, labels.map(|node| UiEvent::Click { node }));
            assert_eq!(ui.ui.windows.tooltip().unwrap().node, labels[0]);
        }
    }
}

#[test] // T-UIS-02: rested pointer, viewport clamp, overlay order and image residency.
fn t_uis_02_tooltip_and_texture_holds() {
    let mut source = r#"
[[root.children]]
kind = "static"
id = "hover"
rect = [0, 0, 200, 120]
tooltip = { literal = "AB" }
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children",
        "normal",
        [190, 80, 198, 88],
        0,
        "red",
    ));
    for (id, policy, asset) in [("always", "always", "blue"), ("linger", "linger", "green")] {
        source.push_str(&image_node("root.children", id, [190, 90, 198, 98], 0, asset));
        source.push_str(&format!("resident='{policy}'\n"));
    }
    let mut ui = Fixture::new(&source);
    ui.controls.settings.linger_seconds = 0.25;
    let held = |asset: &str, held| UiEvent::TextureHold {
        asset: format!("ui/{asset}.png"),
        held,
    };
    assert_eq!(
        ui.step([2.0, 8.0], 0.0, Default::default()),
        [held("blue", true), held("green", true), held("red", true)]
    );
    ui.step([2.0, 8.0], 0.29, Default::default());
    assert_eq!(ui.draw().quads.len(), 3);
    ui.step([2.0, 8.0], 0.01, Default::default());
    let list = ui.draw();
    // Outer and inner one-pixel strokes, and alpha-blended fill inside.
    assert_eq!(ui.canvas.pixel(&list, [0, 0]), 0xff80_8080);
    assert_eq!(ui.canvas.pixel(&list, [1, 1]), 0xffc0_c0c0);
    assert_eq!(ui.canvas.pixel(&list, [2, 2]), 0xff7f_7f7f);
    ui.step([3.0, 8.0], 0.3, Default::default());
    assert_eq!(ui.draw().quads.len(), 3);

    let window = ui.id;
    assert!(ui.ui.windows.hide_immediately(window));
    assert_eq!(ui.step([3.0, 8.0], 0.0, Default::default()), [held("red", false)]);
    ui.step([3.0, 8.0], 0.10, Default::default());
    assert!(ui.ui.windows.show(window, true));
    assert_eq!(ui.step([3.0, 8.0], 0.10, Default::default()), [held("red", true)]);
    assert!(ui.ui.windows.hide_immediately(window));
    assert_eq!(ui.step([3.0, 8.0], 0.0, Default::default()), [held("red", false)]);
    assert!(ui.step([3.0, 8.0], 0.24, Default::default()).is_empty());
    assert_eq!(
        ui.step([3.0, 8.0], 0.02, Default::default()),
        [held("green", false)]
    );
}

#[test] // T-UIS-02: a profile tooltip uses its text style and background over the window.
fn t_uis_02_tooltip_template_wraps() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "static"
id = "hover"
rect = [0, 0, 200, 120]
tooltip = { literal = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA" }
"#,
    );
    let source = r#"
format = 1
design_size = [200, 120]
[root]
kind = "tooltip"
rect = [0, 0, 1, 1]
[[root.children]]
kind = "text"
rect = [0, 0, 1, 1]
font = { role = "ui", size = 9 }
colour = 0xff00ff00
"#;
    let background = image_node("root.children", "background", [0, 0, 1, 1], 0, "red");
    ui.controls.set_tooltip_layout(
        layout::read(format!("{source}{background}").as_bytes())
            .unwrap()
            .root,
    );
    ui.step([100.0, 100.0], 0.0, Default::default());
    assert!(
        ui.step([100.0, 100.0], 0.3, Default::default())
            .contains(&UiEvent::TextureHold {
                asset: "ui/red.png".into(),
                held: true
            })
    );
    let list = ui.draw();
    assert_eq!(list.quads.first().unwrap().rect, [1.0, 54.0, 199.0, 90.0]);
    assert_eq!(ui.canvas.pixel(&list, [1, 54]), RED);
    assert_eq!(ui.canvas.pixel(&list, [7, 64]), WHITE);
    assert_eq!(ui.canvas.pixel(&list, [7, 76]), WHITE);
    assert_eq!(ui.controls.drawn_text().len(), 2);
    assert_eq!(
        ui.step([101.0, 100.0], 0.0, Default::default()),
        [UiEvent::TextureHold {
            asset: "ui/red.png".into(),
            held: false
        }]
    );
}

#[test] // T-UIS-05 (CPU and render): bold, breaks, colour reset, unknown tags and both shadows.
fn t_uis_05_markup_and_shadow() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "text"
id = "text"
rect = [0, 0, 90, 36]
font = { role = "shadow", size = 9 }
colour = 0xff0000ff
shadow = true
text = { literal = "<p><font color=#aB01fE>A</font><b>B</b><br>C<q>D" }
"#,
    );
    let id = ui.find("text");
    let ControlState::Text(state) = &mut ui.tree().node_mut(id).unwrap().control else {
        unreachable!()
    };
    state.markup = true;
    let list = ui.draw();
    let glyphs: Vec<_> = list.quads.iter().map(|quad| (quad.colour, quad.rect)).collect();
    assert_eq!(
        glyphs[..4],
        [
            (0xff00_0000, [1.0, 5.0, 7.0, 11.0]),
            (0xff00_0000, [2.0, 6.0, 8.0, 12.0]),
            (0xff01_0203, [0.0, 3.0, 5.0, 9.0]),
            (0xff01_0203, [1.0, 5.0, 7.0, 11.0]),
        ]
    );
    assert_eq!(ui.canvas.pixel(&list, [0, 4]), 0xffab_01fe);
    assert_eq!(ui.canvas.pixel(&list, [12, 4]), BLUE);
    assert_eq!(ui.canvas.pixel(&list, [24, 16]), BLUE);
    assert_eq!(ui.canvas.pixel(&list, [32, 16]), WHITE);
    ui.canvas.assert_image(
        &list,
        [0, 3],
        &["ssssssssssss..", "MMMMMMBBBBBBB.", "MMMMMMBBBBBBBs"],
    );
}

#[test]
fn t_uis_05_runtime_icon_covers_layout_with_text_overlay() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "window"
id = "row"
rect = [0, 0, 32, 24]
[[root.children.children]]
kind = "area"
id = "slot"
rect = [0, 0, 20, 20]
area_kind = "group"
[[root.children.children]]
kind = "image"
id = "background"
rect = [0, 0, 28, 24]
texture = "ui/blue.png"
uv = [0, 0, 8, 8]
[[root.children.children]]
kind = "button"
id = "frame"
rect = [0, 0, 24, 22]
[[root.children.children.children]]
kind = "image"
id = "face"
rect = [0, 0, 24, 22]
role = 0
texture = "ui/grey.png"
uv = [0, 0, 8, 8]
[[root.children.children]]
kind = "text"
id = "count"
rect = [0, 0, 20, 20]
font = { role = "ui", size = 9 }
colour = 0xff00ff00
text = { literal = "A" }
"#,
    );
    let slot = ui.find("row/slot");
    let count = ui.find("row/count");
    ui.tree().set_runtime_draws(vec![
        RuntimeDraw::Icon {
            slot,
            asset: "ui/red.png".into(),
            uv: [0.25, 0.0, 0.75, 0.5],
        },
        RuntimeDraw::Overlay(count),
    ]);
    let draw = ui.draw();
    assert!(
        draw.quads
            .iter()
            .any(|quad| matches!(&quad.texture, UiTexture::MappedAsset { id, .. }
        if id == "ui/red.png")
                && quad.uv == [0.25, 0.0, 0.75, 0.5])
    );
    assert_eq!(ui.canvas.pixel(&draw, [19, 19]), RED);
    assert_eq!(ui.canvas.pixel(&draw, [21, 19]), GREY);
    assert_eq!(ui.canvas.pixel(&draw, [26, 19]), BLUE);
    assert_eq!(ui.canvas.pixel(&draw, [0, 4]), GREEN);
}

#[test]
fn t_nqp_03_quest_text_drops_one_space_on_each_line() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "text"
id = "talk"
rect = [0, 0, 90, 70]
font = { role = "ui", size = 9 }
text = { literal = " A<br><b> B</b><br>  AB" }
"#,
    );
    let talk = ui.find("talk");
    let ControlState::Text(text) = &mut ui.tree().node_mut(talk).unwrap().control else {
        unreachable!()
    };
    text.trim_line_start = true;
    text.markup = true;
    let trimmed = ui.draw();
    let node = ui.tree().node_mut(talk).unwrap();
    let ControlState::Text(text) = &mut node.control else {
        unreachable!()
    };
    text.trim_line_start = false;
    node.text = Some("A<br><b>B</b><br> AB".into());
    assert_eq!(trimmed.quads, ui.draw().quads);
}

/// NQP-023 (Q-2070): a line breaks where its width plus the wrap margin would exceed the control's; 0 keeps the
/// control's width.
#[test]
fn nqp_023_wrap_margin_breaks_lines_before_the_controls_width() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "text"
id = "talk"
rect = [0, 0, 90, 70]
font = { role = "ui", size = 9 }
"#,
    );
    let talk = ui.find("talk");
    let mut draw = |text: &str, margin: u16| {
        let node = ui.tree().node_mut(talk).unwrap();
        node.text = Some(text.into());
        let ControlState::Text(state) = &mut node.control else {
            unreachable!()
        };
        state.markup = true;
        state.wrap_margin = margin;
        ui.draw().quads
    };
    let one_line = draw("AAAA BBBB", 0);
    let broken = draw("AAAA<br>BBBB", 0);
    assert_ne!(one_line, broken, "the text fits the control's width on one line");
    assert_eq!(draw("AAAA BBBB", 60), broken);
    assert_eq!(draw("AAAA BBBB", 0), one_line);
}

const WHITE: u32 = 0xffff_ffff;
const RED: u32 = 0xffff_0000;
const GREEN: u32 = 0xff00_ff00;
const BLUE: u32 = 0xff00_00ff;
const GREY: u32 = 0xff66_6666;

// Small pixel-exact compositor for this suite's synthetic point-filtered draw lists.
#[derive(Default)]
struct Canvas {
    atlas: HashMap<(GlyphAtlasId, u32, u32), u8>,
}

impl Canvas {
    fn apply_atlases(&mut self, list: &UiDrawList) {
        for update in &list.glyph_atlas_updates {
            match update {
                GlyphAtlasUpdate::Create { atlas, .. } | GlyphAtlasUpdate::Remove { atlas } => {
                    self.atlas.retain(|(id, _, _), _| id != atlas);
                }
                GlyphAtlasUpdate::Upload {
                    atlas,
                    origin: [x, y],
                    size: [w, _],
                    coverage,
                } => {
                    for (i, alpha) in coverage.iter().copied().enumerate() {
                        self.atlas
                            .insert((*atlas, x + i as u32 % w, y + i as u32 / w), alpha);
                    }
                }
            }
        }
    }

    fn pixel(&self, list: &UiDrawList, [x, y]: [i32; 2]) -> u32 {
        let [x, y] = [x as f32 + 0.5, y as f32 + 0.5];
        let mut pixel = WHITE;
        for quad in &list.quads {
            let [l, t, r, b] = quad.rect;
            if !(x >= l && x < r && y >= t && y < b) {
                continue;
            }
            let [u0, v0, u1, v1] = quad.uv;
            let u = (u0 + (x - l) / (r - l) * (u1 - u0)).floor() as u32;
            let v = (v0 + (y - t) / (b - t) * (v1 - v0)).floor() as u32;
            let source = match &quad.texture {
                UiTexture::Solid => WHITE,
                UiTexture::Asset(asset) | UiTexture::MappedAsset { id: asset, .. } => match asset.as_str() {
                    "ui/red.png" => RED,
                    "ui/blue.png" => BLUE,
                    "ui/green.png" => GREEN,
                    "ui/grey.png" => GREY,
                    "ui/striped.png" => {
                        if (u / 2).is_multiple_of(2) {
                            RED
                        } else {
                            BLUE
                        }
                    }
                    _ => WHITE,
                },
                UiTexture::GlyphAtlas(id) => u32::from_be_bytes([self.atlas[&(*id, u, v)], 255, 255, 255]),
                UiTexture::SolidTriangle => {
                    panic!("the layout controls fixture only uses rectangular texel-space quads")
                }
            };
            let mul = |a, b| ((u16::from(a) * u16::from(b) + 127) / 255) as u8;
            let [a, r, g, b] = source.to_be_bytes();
            let [ca, cr, cg, cb] = quad.colour.to_be_bytes();
            let alpha = mul(a, ca);
            let [_, dr, dg, db] = pixel.to_be_bytes();
            let blend = |src, dst, color| mul(mul(src, color), alpha) + mul(dst, 255 - alpha);
            pixel = u32::from_be_bytes([255, blend(r, dr, cr), blend(g, dg, cg), blend(b, db, cb)]);
        }
        pixel
    }

    fn assert_image(&self, list: &UiDrawList, [x, y]: [i32; 2], expected: &[&str]) {
        let actual: Vec<String> = expected
            .iter()
            .enumerate()
            .map(|(dy, row)| {
                (0..row.len())
                    .map(|dx| match self.pixel(list, [x + dx as i32, y + dy as i32]) {
                        WHITE => '.',
                        RED => 'R',
                        BLUE => 'B',
                        GREEN => 'G',
                        GREY => 'g',
                        0xffab_01fe => 'M',
                        0xff01_0203 => 's',
                        0xff00_0000 => 'k',
                        other => panic!("unexpected pixel {other:08x} at ({dx},{dy})"),
                    })
                    .collect()
            })
            .collect();
        assert_eq!(actual, expected);
    }
}

// Synthetic square glyph with a 500-unit advance, plus a 250-unit blank space.
fn test_font() -> Vec<u8> {
    test_font_metrics(800, 200, 500)
}

fn test_font_metrics(ascent: u16, descent: u16, advance: u16) -> Vec<u8> {
    fn put(data: &mut [u8], pos: usize, val: u16) {
        data[pos..pos + 2].copy_from_slice(&val.to_be_bytes());
    }
    let mut head = vec![0; 54];
    head[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5f0f_3cf5_u32.to_be_bytes());
    put(&mut head, 18, 1000);
    put(&mut head, 40, 500);
    put(&mut head, 42, 500);
    let mut hhea = vec![0; 36];
    hhea[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    put(&mut hhea, 4, 800);
    put(&mut hhea, 6, -200_i16 as u16);
    put(&mut hhea, 10, 500);
    put(&mut hhea, 34, 3);
    let mut maxp = vec![0; 32];
    maxp[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    put(&mut maxp, 4, 3);
    put(&mut maxp, 6, 4);
    put(&mut maxp, 8, 1);
    let glyph: Vec<_> = [
        1u16,
        0,
        0,
        500,
        500,
        3,
        0,
        0x0101,
        0x0101,
        0,
        500,
        0,
        -500i16 as u16,
        0,
        0,
        500,
        0,
    ]
    .into_iter()
    .flat_map(u16::to_be_bytes)
    .collect();
    let loca: Vec<_> = [0u16, 17, 34, 34]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect();
    let hmtx: Vec<_> = [advance, 0, advance, 0, 250, 0]
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect();
    let mut cmap = Vec::new();
    for value in [0u16, 1, 3, 10, 0, 12, 13, 0] {
        cmap.extend(value.to_be_bytes());
    }
    for value in [52u32, 0, 3, 32, 32, 2, 33, 126, 1, 233, 233, 1] {
        cmap.extend(value.to_be_bytes());
    }
    let mut os2 = vec![0; 78];
    put(&mut os2, 74, ascent);
    put(&mut os2, 76, descent);
    let tables = [
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"glyf", [glyph.clone(), glyph].concat()),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
    ];
    let mut sfnt = vec![0; 12 + tables.len() * 16];
    sfnt[..4].copy_from_slice(&0x0001_0000_u32.to_be_bytes());
    put(&mut sfnt, 4, tables.len() as u16);
    for (i, (tag, table)) in tables.into_iter().enumerate() {
        let record = 12 + i * 16;
        let offset = sfnt.len() as u32;
        sfnt[record..record + 4].copy_from_slice(&tag);
        sfnt[record + 8..record + 12].copy_from_slice(&offset.to_be_bytes());
        sfnt[record + 12..record + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
        sfnt.extend(table);
        sfnt.resize(sfnt.len().next_multiple_of(4), 0);
    }
    sfnt
}

#[test]
fn t_hud_010_repeating_a_clamped_target_preserves_delay_and_fill() {
    let mut source = "
[[root.children]]
kind = 'progress'
id = 'bar'
rect = [10, 10, 90, 18]
direction = 'right'
"
    .to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "fill",
        [0, 0, 80, 8],
        1,
        "green",
    ));
    let mut ui = Fixture::new(&source);
    let id = ui.find("bar");
    let target = |ui: &mut Fixture, immediate: bool| {
        let ControlState::Progress(bar) = &mut ui.tree().node_mut(id).unwrap().control else {
            unreachable!()
        };
        if immediate {
            bar.set(0, 100, 101);
        } else {
            bar.move_to(101, 100.0, 0.25);
        }
    };
    target(&mut ui, false);
    ui.step([0.0, 0.0], 0.125, Default::default());
    target(&mut ui, false);
    ui.step([0.0, 0.0], 0.25, Default::default());
    let width = |ui: &mut Fixture| {
        let quad = ui
            .draw()
            .quads
            .into_iter()
            .find(|quad| quad.texture == UiTexture::Asset("ui/green.png".into()))
            .unwrap();
        quad.rect[2] - quad.rect[0]
    };
    assert_eq!(width(&mut ui), 10.0);
    target(&mut ui, true);
    assert_eq!(width(&mut ui), 10.0);
    ui.step([0.0, 0.0], 0.25, Default::default());
    assert_eq!(width(&mut ui), 30.0);
}

#[test]
fn t_uis_040_hover_timer_runs_during_motion_and_line_feeds_use_the_control_colour() {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "static"
id = "hover"
rect = [0, 0, 200, 120]
tooltip = { literal = "A\nB" }
"#,
    );
    let hover = ui.find("hover");
    // The font fixture puts the first glyph at the text origin.
    ui.tree().node_mut(hover).unwrap().tooltip_colour = Some(GREEN);
    for x in [99.0, 100.0, 101.0] {
        ui.step([x, 100.0], 0.1, Default::default());
        assert!(ui.draw().quads.is_empty());
    }
    ui.step([101.0, 100.0], 0.0, Default::default());
    let list = ui.draw();
    let bounds = list.quads[0].rect;
    let glyph = list.quads.iter().find(|quad| quad.colour == GREEN).unwrap();
    assert_eq!(glyph.rect[0], bounds[0]);
    ui.step([101.0, 100.0], 0.0, Default::default());
    assert_eq!(ui.draw().quads.len(), list.quads.len());
    ui.step([102.0, 100.0], 0.3, Default::default());
    ui.step([102.0, 100.0], 0.0, Default::default());
    assert!(ui.draw().quads.is_empty());
}

#[test]
fn t_str_05_line_feed_is_independent_of_size_basis_and_controls_count_cells() {
    let bytes = std::sync::Arc::<[u8]>::from(test_font_metrics(900, 300, 556));
    let engine = |basis: &str, feed: Option<&str>| {
        let role = format!(
            "[roles.ui]\nregular = 'fonts/test.ttf'\nshaping = 'plain'\nsize_basis = '{basis}'\n{}",
            feed.map(|feed| format!("line_feed = '{feed}'"))
                .unwrap_or_default()
        );
        TextEngine::new(roles::read(role.as_bytes()).unwrap(), |_| Some(bytes.clone())).unwrap()
    };
    let font = cs_formats::layout::Font {
        role: "ui".into(),
        size: 10.0,
        bold: false,
        italic: false,
    };
    for (basis, width, cell) in [("cell", 6.0, 13.0), ("em", 7.0, 16.0)] {
        let default = engine(basis, None);
        assert_eq!(default.line_feed_height(&font, 1.0), cell);
        let mut size = engine(basis, Some("size"));
        let measurement = size.shape_line(&font, 1.0, "A").unwrap().measurement;
        assert_eq!((measurement.width, measurement.line_height), (width, cell));
        assert_eq!(size.line_feed_height(&font, 1.0), 13.0);
        assert_eq!(size.text_height(&font, 1.0, "A\nA\nA", 2.0), 45.0);
        let mut list = UiDrawList::default();
        size.begin_frame(&mut list)
            .draw(
                &font,
                1.0,
                "A\nA\nA",
                cs_ui::text::TextDraw {
                    line_spacing: 2.0,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(list.quads[1].rect[1] - list.quads[0].rect[1], 15.0);
        assert_eq!(list.quads[2].rect[1] - list.quads[0].rect[1], 30.0);
    }
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "lines"
kind = "text"
font = { role = "ui", size = 10 }
text = { literal = "A\nA\nA" }
rect = [0, 0, 40, 30]
"#,
    );
    fixture.controls.text = engine("em", Some("size"));
    let list = fixture.draw();
    assert_eq!(
        list.quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            .count(),
        1
    );
}

// STR-025, UIS-033 (Q-1637): a `cell` face whose rounded ascent and descent add up to more than P measures its cell
// at P, so a 13 px multi-line control at 10 pt (P 13) shows one line instead of none.
#[test]
fn q1637_a_13_px_multiline_control_at_10_pt_draws_one_line() {
    let bytes = std::sync::Arc::<[u8]>::from(test_font_metrics(905, 212, 556));
    let role = b"[roles.ui]\nregular = 'fonts/test.ttf'\nshaping = 'plain'\nsize_basis = 'cell'\n";
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "lines"
kind = "text"
font = { role = "ui", size = 10 }
text = { literal = "A\nA\nA" }
rect = [0, 0, 40, 13]
"#,
    );
    fixture.controls.text = TextEngine::new(roles::read(role).unwrap(), |_| Some(bytes.clone())).unwrap();
    let font = cs_formats::layout::Font {
        role: "ui".into(),
        size: 10.0,
        bold: false,
        italic: false,
    };
    assert_eq!(fixture.controls.text.line_feed_height(&font, 1.0), 13.0);
    let list = fixture.draw();
    assert_eq!(
        list.quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            .count(),
        1
    );
}

// STR-025: with `line_feed = "size"` a 9 pt `cell` face whose winAscent and winDescent round to C 11 has L 12. A
// multi-line control feeds L + spacing; a body whose rows the client counts (HLP-032) opts into C + spacing.
#[test]
fn str_025_cell_pitch_advances_multiline_text_by_the_cell_instead_of_the_line_feed() {
    let bytes = std::sync::Arc::<[u8]>::from(test_font_metrics(928, 236, 556));
    let role =
        b"[roles.ui]\nregular = 'fonts/test.ttf'\nshaping = 'plain'\nsize_basis = 'cell'\nline_feed = 'size'\n";
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "lines"
kind = "text"
font = { role = "ui", size = 9 }
text = { literal = "A\nA\nA" }
rect = [0, 0, 40, 60]
line_spacing = 3
"#,
    );
    fixture.controls.text = TextEngine::new(roles::read(role).unwrap(), |_| Some(bytes.clone())).unwrap();
    let font = cs_formats::layout::Font {
        role: "ui".into(),
        size: 9.0,
        bold: false,
        italic: false,
    };
    let measured = fixture
        .controls
        .text
        .shape_line(&font, 1.0, "A")
        .unwrap()
        .measurement;
    assert_eq!(measured.line_height, 11.0);
    assert_eq!(fixture.controls.text.line_feed_height(&font, 1.0), 12.0);
    let tops = |fixture: &mut Fixture| -> Vec<f32> {
        fixture
            .draw()
            .quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            .map(|quad| quad.rect[1])
            .collect()
    };
    let feed = tops(&mut fixture);
    assert_eq!(feed.len(), 3);
    assert_eq!([feed[1] - feed[0], feed[2] - feed[0]], [15.0, 30.0]);
    let lines = fixture.find("lines");
    let ControlState::Text(text) = &mut fixture.tree().node_mut(lines).unwrap().control else {
        unreachable!()
    };
    text.cell_pitch = true;
    let cell = tops(&mut fixture);
    assert_eq!(cell.len(), 3);
    assert_eq!(cell[0], feed[0]);
    assert_eq!([cell[1] - cell[0], cell[2] - cell[0]], [14.0, 28.0]);
}

#[test]
fn shadowed_multiline_draws_regular_and_rewraps_in_regular_after_its_first_layout() {
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "label"
kind = "text"
font = { role = "ui", size = 12, bold = true, italic = true }
text = { literal = "AA" }
rect = [0, 0, 16, 70]
shadow = true
"#,
    );
    let role = roles::read(b"[roles.ui]\nregular = 'fonts/test.ttf'\nmode = 'crisp'\n").unwrap();
    let bytes = std::sync::Arc::<[u8]>::from(test_font());
    fixture.controls.text = TextEngine::new(role, |_| Some(bytes.clone()))
        .unwrap()
        .with_control_text_options(cs_ui::text::markup::UnknownTags::Text, true);
    let label = fixture.find("label");
    let first = fixture.draw();
    let fills = |list: &UiDrawList| {
        list.quads
            .iter()
            .filter(|quad| quad.colour == u32::MAX && matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            .map(|quad| quad.rect)
            .collect::<Vec<_>>()
    };
    let first = fills(&first);
    assert_eq!(first.len(), 2);
    assert!(first[0][1] < first[1][1], "first wrap uses the authored face");
    assert_eq!(first[0][2] - first[0][0], 8.0, "the fill uses the regular face");
    fixture.tree().node_mut(label).unwrap().text = Some("BB".into());
    let second = fills(&fixture.draw());
    assert_eq!(second.len(), 2);
    assert_eq!(second[0][1], second[1][1], "later wraps use the regular face");
}

#[test]
fn caret_is_visible_and_hidden_for_point_four_seconds_each() {
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "entry"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 15, 120, 60]
"#,
    );
    fixture.step([20.0, 22.0], 0.0, press());
    let visible = |fixture: &mut Fixture| {
        fixture
            .draw()
            .quads
            .iter()
            .any(|quad| quad.texture == UiTexture::Solid && quad.rect[2] - quad.rect[0] == 1.0)
    };
    assert!(visible(&mut fixture));
    fixture.step([20.0, 22.0], 0.0, release());
    fixture.step([20.0, 22.0], 0.39, MouseButtonState::default());
    assert!(visible(&mut fixture));
    fixture.step([20.0, 22.0], 0.02, MouseButtonState::default());
    assert!(!visible(&mut fixture));
    fixture.step([20.0, 22.0], 0.38, MouseButtonState::default());
    assert!(!visible(&mut fixture));
    fixture.step([20.0, 22.0], 0.02, MouseButtonState::default());
    assert!(visible(&mut fixture));
}

use cs_platform::input::KeyLocation;
use cs_ui::{
    UiFrame,
    input::{ButtonState, KeyEvent, KeyboardEvent, LogicalKey, Modifiers, NamedKey, PhysicalKey, TextEvent},
    text::TextMetrics as _,
};

/// A platform double that records input-method calls and holds a clipboard (UIS-034, UIS-061).
#[derive(Default)]
struct Ime {
    allowed: Vec<bool>,
    purposes: Vec<ImePurpose>,
    areas: Vec<Rect>,
    clipboard: Option<String>,
    system_window: bool,
}

impl UiPlatform for Ime {
    fn set_ime_allowed(&mut self, allowed: bool) {
        self.allowed.push(allowed);
    }
    fn set_ime_purpose(&mut self, purpose: ImePurpose) {
        self.purposes.push(purpose);
    }
    fn set_ime_cursor_area(&mut self, rect: Rect) {
        self.areas.push(rect);
    }
    fn clipboard_text(&mut self) -> Option<String> {
        self.clipboard.clone()
    }
    fn set_clipboard_text(&mut self, text: &str) {
        self.clipboard = Some(text.into());
    }
    fn has_system_composition_window(&self) -> bool {
        self.system_window
    }
    fn set_cursor_shape(&mut self, _: CursorShape) {}
}

fn logical(logical: LogicalKey) -> KeyboardEvent {
    KeyboardEvent::Key(KeyEvent {
        physical: PhysicalKey::Unidentified(None),
        logical,
        location: KeyLocation::Standard,
        state: ButtonState::Pressed,
        repeat: false,
        synthetic: false,
    })
}

fn named(key: NamedKey) -> KeyboardEvent {
    logical(LogicalKey::Named(key))
}

fn typed(text: &str) -> KeyboardEvent {
    KeyboardEvent::Text(TextEvent::Chars(text.into()))
}

fn modifiers(shift: bool, shortcut: bool) -> KeyboardEvent {
    // The shortcut modifier is Control, or Command on macOS.
    KeyboardEvent::Modifiers(Modifiers {
        shift,
        control: shortcut,
        logo: shortcut,
        alt: false,
    })
}

fn shortcut(key: &str) -> [KeyboardEvent; 3] {
    [
        modifiers(false, true),
        logical(LogicalKey::Character(key.into())),
        modifiers(false, false),
    ]
}

const UI_FONT: cs_formats::layout::Font = cs_formats::layout::Font {
    role: String::new(),
    size: 10.0,
    bold: false,
    italic: false,
};

impl Fixture {
    fn keys(&mut self, platform: &mut Ime, keyboard: impl IntoIterator<Item = KeyboardEvent>) -> UiFrame {
        self.ui.frame_sampled(
            UiInput {
                keyboard: keyboard.into_iter().collect(),
                ..UiInput::default()
            },
            Duration::ZERO,
            platform,
            &mut self.controls,
        )
    }

    fn pointer(&mut self, platform: &mut Ime, [x, y]: [f64; 2], left: MouseButtonState, shift: bool) {
        self.ui.frame_sampled(
            UiInput {
                cursor: Some(CursorPosition { x, y }),
                left,
                modifiers: Modifiers {
                    shift,
                    ..Modifiers::default()
                },
                ..UiInput::default()
            },
            Duration::ZERO,
            platform,
            &mut self.controls,
        );
    }

    /// The committed value, which is the authored text until the entry is edited.
    fn value(&mut self, id: NodeId) -> String {
        let node = self.tree().node(id).unwrap();
        match (&node.text, &node.kind) {
            (Some(text), _) => text.clone(),
            (None, layout::NodeKind::Entry(spec)) => match &spec.text.text {
                Some(TextValue::Literal(text)) => text.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    /// The advance of one square glyph and of a space, and the line height, at the entry font size.
    fn metrics(&mut self) -> [f32; 3] {
        let font = cs_formats::layout::Font {
            role: "ui".into(),
            ..UI_FONT
        };
        let glyph = self.controls.text.measure(&font, 1.0, "A");
        let space = self.controls.text.measure(&font, 1.0, " ").width;
        assert!(glyph.width > space && space > 0.0);
        [glyph.width, space, glyph.line_height]
    }

    fn click(&mut self, platform: &mut Ime, point: [f64; 2]) {
        self.pointer(platform, point, press(), false);
        self.pointer(platform, point, release(), false);
    }

    /// Recorded text lines whose pen bounds start inside `rect` vertically.
    fn drawn_lines(&mut self, [_, top, _, bottom]: Rect) -> Vec<[f32; 4]> {
        self.draw();
        self.controls
            .drawn_text()
            .iter()
            .map(|line| line.bounds)
            .filter(|&[_, y, _, _]| y >= top as f32 && y < bottom as f32)
            .collect()
    }
}

fn changed(frame: &UiFrame, id: NodeId) -> usize {
    frame
        .events
        .iter()
        .filter(|event| **event == UiEvent::TextChanged { node: id })
        .count()
}

#[test] // T-UIS-04 (UIS-034): typing, grapheme-wise movement and deletion, selection, byte limit, Enter and Tab.
fn t_uis_04_entry_edits_by_grapheme_within_its_byte_limit() {
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "entry"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 10, 190, 30]
max_bytes = 8
"#,
    );
    let id = fixture.find("entry");
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 20.0]);
    assert_eq!(fixture.tree().focused_entry(), Some(id));

    let frame = fixture.keys(&mut ime, [typed("ab"), typed("e\u{301}")]);
    assert_eq!(changed(&frame, id), 2);
    // Typed text is stored composed (NFC).
    assert_eq!(fixture.value(id), "ab\u{e9}");
    fixture.keys(&mut ime, [named(NamedKey::ArrowLeft), named(NamedKey::Backspace)]);
    assert_eq!(fixture.value(id), "a\u{e9}");
    fixture.keys(&mut ime, [named(NamedKey::Delete)]);
    assert_eq!(fixture.value(id), "a");
    fixture.keys(
        &mut ime,
        [
            named(NamedKey::Home),
            typed("x"),
            named(NamedKey::End),
            typed("y"),
        ],
    );
    assert_eq!(fixture.value(id), "xay");
    // Only whole graphemes that fit in eight bytes are inserted; the rest is dropped.
    fixture.keys(&mut ime, [typed("\u{65e5}\u{672c}")]);
    assert_eq!(fixture.value(id), "xay\u{65e5}");
    let frame = fixture.keys(&mut ime, [typed("\u{672c}")]);
    assert_eq!(changed(&frame, id), 0);
    assert_eq!(fixture.value(id), "xay\u{65e5}");

    // Shift extends a selection by graphemes; typing replaces it.
    fixture.keys(
        &mut ime,
        [
            modifiers(true, false),
            named(NamedKey::ArrowLeft),
            named(NamedKey::ArrowLeft),
            modifiers(false, false),
            typed("Z"),
        ],
    );
    assert_eq!(fixture.value(id), "xaZ");
    // Without Shift, an arrow collapses a selection to its own edge instead of moving on.
    fixture.keys(
        &mut ime,
        [
            named(NamedKey::Home),
            modifiers(true, false),
            named(NamedKey::ArrowRight),
            modifiers(false, false),
            named(NamedKey::ArrowRight),
            typed("-"),
        ],
    );
    assert_eq!(fixture.value(id), "x-aZ");
    fixture.keys(
        &mut ime,
        [
            modifiers(true, false),
            named(NamedKey::ArrowLeft),
            modifiers(false, false),
            named(NamedKey::ArrowLeft),
            typed("+"),
        ],
    );
    assert_eq!(fixture.value(id), "x+-aZ");
    // Backspace and Delete remove a selection as a whole.
    fixture.keys(
        &mut ime,
        [
            modifiers(true, false),
            named(NamedKey::End),
            modifiers(false, false),
            named(NamedKey::Delete),
        ],
    );
    assert_eq!(fixture.value(id), "x+");
    fixture.keys(
        &mut ime,
        [
            modifiers(true, false),
            named(NamedKey::Home),
            modifiers(false, false),
            named(NamedKey::Backspace),
        ],
    );
    assert_eq!(fixture.value(id), "");
    fixture.keys(&mut ime, [typed("ok")]);

    // Enter submits a single-line entry; Tab and character keys are taken without editing; Escape is not.
    let frame = fixture.keys(
        &mut ime,
        [
            named(NamedKey::Enter),
            named(NamedKey::Tab),
            logical(LogicalKey::Character("q".into())),
            named(NamedKey::Escape),
        ],
    );
    assert_eq!(frame.events, [UiEvent::Submit { node: id }]);
    assert_eq!(frame.unhandled_keyboard, [named(NamedKey::Escape)]);
    assert_eq!(fixture.value(id), "ok");
    // Released and synthetic keys do nothing.
    let mut release = named(NamedKey::Backspace);
    if let KeyboardEvent::Key(key) = &mut release {
        key.state = ButtonState::Released;
    }
    let mut synthetic = named(NamedKey::Backspace);
    if let KeyboardEvent::Key(key) = &mut synthetic {
        key.synthetic = true;
    }
    fixture.keys(&mut ime, [release, synthetic]);
    assert_eq!(fixture.value(id), "ok");
}

#[test] // T-UIS-04 (UIS-034): select-all, copy, cut and paste through the platform clipboard; password and digits.
fn t_uis_04_entry_clipboard_password_and_digits() {
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "plain"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 10, 190, 30]
text = { literal = "hello" }
[[root.children]]
id = "secret"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 40, 190, 60]
password = true
[[root.children]]
id = "number"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 70, 190, 90]
digits = true
max_bytes = 4
"#,
    );
    let [plain, secret, number] = ["plain", "secret", "number"].map(|id| fixture.find(id));
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 20.0]);
    assert_eq!(ime.allowed, [true]);
    assert_eq!(fixture.value(plain), "hello");

    // Copy with nothing selected leaves the clipboard alone.
    fixture.keys(&mut ime, shortcut("c"));
    assert_eq!(ime.clipboard, None);
    fixture.keys(&mut ime, shortcut("a").into_iter().chain(shortcut("C")));
    assert_eq!(ime.clipboard.as_deref(), Some("hello"));
    assert_eq!(fixture.value(plain), "hello");
    let frame = fixture.keys(&mut ime, shortcut("x"));
    assert_eq!(changed(&frame, plain), 1);
    assert_eq!(fixture.value(plain), "");
    // Line breaks are not pasted into a single-line entry.
    ime.clipboard = Some("one\r\ntwo".into());
    fixture.keys(&mut ime, shortcut("v"));
    assert_eq!(fixture.value(plain), "onetwo");
    // A field may substitute line breaks; the named Paste key works as the shortcut does.
    if let ControlState::Entry(entry) = &mut fixture.tree().node_mut(plain).unwrap().control {
        entry.newline = Some(" ".into());
    }
    ime.clipboard = Some("a\rb".into());
    fixture.keys(&mut ime, [named(NamedKey::Paste)]);
    assert_eq!(fixture.value(plain), "onetwoa b");
    fixture.keys(
        &mut ime,
        [
            named(NamedKey::Home),
            modifiers(true, false),
            named(NamedKey::ArrowRight),
        ],
    );
    fixture.keys(&mut ime, [modifiers(false, false), named(NamedKey::Copy)]);
    assert_eq!(ime.clipboard.as_deref(), Some("o"));
    fixture.keys(&mut ime, [named(NamedKey::Cut)]);
    assert_eq!(ime.clipboard.as_deref(), Some("o"));
    assert_eq!(fixture.value(plain), "netwoa b");
    // An unbound shortcut letter is taken without editing; modifier changes pass on.
    let frame = fixture.keys(&mut ime, shortcut("q"));
    assert_eq!(
        frame.unhandled_keyboard,
        [modifiers(false, true), modifiers(false, false)]
    );
    assert_eq!(fixture.value(plain), "netwoa b");

    // A password entry turns the input method off, declares its purpose and never copies or cuts.
    fixture.click(&mut ime, [12.0, 50.0]);
    assert_eq!(ime.allowed, [true, false]);
    assert_eq!(ime.purposes, [ImePurpose::Password]);
    fixture.keys(&mut ime, [typed("pw")]);
    fixture.keys(
        &mut ime,
        shortcut("a")
            .into_iter()
            .chain(shortcut("c"))
            .chain(shortcut("x")),
    );
    assert_eq!(fixture.value(secret), "pw");
    assert_eq!(ime.clipboard.as_deref(), Some("o"));
    // A composition cannot start in it.
    fixture.keys(
        &mut ime,
        [KeyboardEvent::Text(TextEvent::CompositionStart), typed("q")],
    );
    assert_eq!(fixture.value(secret), "q");

    // A digits entry keeps only 0-9, up to its byte limit, and has no input method either.
    fixture.click(&mut ime, [12.0, 80.0]);
    assert_eq!(ime.purposes, [ImePurpose::Password, ImePurpose::Normal]);
    assert_eq!(ime.allowed, [true, false]);
    fixture.keys(&mut ime, [typed("1a2b3"), typed("x"), typed("456")]);
    assert_eq!(fixture.value(number), "1234");
}

/// A fixture with one entry whose rectangle is given in glyph advances and line heights.
fn sized_entry(options: &str, glyphs: f32, lines: f32) -> (Fixture, NodeId, [f32; 3]) {
    let [glyph, space, height] = Fixture::new("").metrics();
    let right = 10 + (glyphs * glyph).ceil() as i32;
    let bottom = 10 + (lines * height).round() as i32;
    let mut fixture = Fixture::new(&format!(
        "[[root.children]]\nid = 'entry'\nkind = 'entry'\nfont = {{ role = 'ui', size = 10 }}\n\
         rect = [10, 10, {right}, {bottom}]\n{options}"
    ));
    let id = fixture.find("entry");
    (fixture, id, [glyph, space, height])
}

#[test] // T-UIS-04 (UIS-034, UIS-033): Enter breaks a multi-line entry; Home and End stay on the line; text wraps
// at spaces or whole graphemes; the view follows the caret down and back up.
fn t_uis_04_multi_line_entry_breaks_wraps_and_follows_the_caret() {
    let (mut fixture, id, [glyph, space, height]) =
        sized_entry("multi_line = true\nauto_scroll = true", 3.3, 2.0);
    let rect = fixture.tree().node(id).unwrap().rect;
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 12.0]);
    let frame = fixture.keys(&mut ime, [typed("ab"), named(NamedKey::Enter), typed("cd")]);
    assert!(!frame.events.contains(&UiEvent::Submit { node: id }));
    assert_eq!(fixture.value(id), "ab\ncd");
    fixture.keys(
        &mut ime,
        [
            named(NamedKey::Home),
            typed("X"),
            named(NamedKey::End),
            typed("Y"),
        ],
    );
    assert_eq!(fixture.value(id), "ab\nXcdY");
    fixture.keys(
        &mut ime,
        [
            named(NamedKey::Home),
            named(NamedKey::ArrowLeft),
            named(NamedKey::Home),
            named(NamedKey::End),
            typed("Z"),
        ],
    );
    assert_eq!(fixture.value(id), "abZ\nXcdY");

    // "XcdY" wraps after three glyphs. Two of the three lines fit, from the top.
    let top = rect[1] as f32;
    let lines = fixture.drawn_lines(rect);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!([lines[0][1], lines[1][1]], [top, top + height]);
    assert_eq!(lines[1][2] - lines[1][0], 3.0 * glyph);
    // With the caret on the last line, the view scrolls down by one line.
    fixture.keys(&mut ime, [named(NamedKey::ArrowRight), named(NamedKey::End)]);
    let lines = fixture.drawn_lines([rect[0], rect[1] - 100, rect[2], rect[3]]);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!([lines[0][1], lines[1][1]], [top, top + height]);
    assert_eq!(
        lines[0][2] - lines[0][0],
        3.0 * glyph,
        "the wrapped line is now first"
    );
    assert_eq!(lines[1][2] - lines[1][0], glyph);

    // A line breaks after its last space that fits; Home scrolls back to the start.
    fixture.keys(
        &mut ime,
        shortcut("a")
            .into_iter()
            .chain([typed("a bcdef"), named(NamedKey::Home)]),
    );
    let lines = fixture.drawn_lines(rect);
    assert_eq!(
        lines.iter().map(|[l, _, r, _]| r - l).collect::<Vec<_>>(),
        [glyph + space, 3.0 * glyph]
    );
}

#[test] // T-UIS-04 (UIS-034, #257): every wrapped line of a multi-line entry starts at its left edge, and the
// view never scrolls sideways; a click, the caret and a selection on the second line sit where it is drawn.
fn t_uis_04_wrapped_lines_start_at_the_left_edge() {
    let (mut fixture, id, [glyph, _, height]) =
        sized_entry("multi_line = true\nauto_scroll = true", 3.3, 3.0);
    let rect = fixture.tree().node(id).unwrap().rect;
    let [left, top] = [rect[0] as f32, rect[1] as f32];
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 12.0]);
    // "abcdefgh" wraps by whole graphemes, three to a line; with the caret at the end, past the right edge of where
    // a sideways scroll would have put it.
    fixture.keys(&mut ime, [typed("abcdefgh")]);
    let lines = fixture.drawn_lines(rect);
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(
        lines.iter().map(|line| line[0]).collect::<Vec<_>>(),
        [left; 3],
        "every line starts at the left edge: {lines:?}"
    );
    assert_eq!(
        lines.iter().map(|line| line[1]).collect::<Vec<_>>(),
        [top, top + height, top + 2.0 * height]
    );
    assert_eq!(
        lines.iter().map(|[l, _, r, _]| r - l).collect::<Vec<_>>(),
        [3.0 * glyph, 3.0 * glyph, 2.0 * glyph]
    );
    // A click after the second line's first glyph puts the caret there, drawn there.
    let second = f64::from(top + height + height / 2.0);
    fixture.click(&mut ime, [f64::from(left + glyph) + 1.0, second]);
    let caret = *ime.areas.last().unwrap();
    assert_eq!(
        [caret[0], caret[1]],
        [(left + glyph).round() as i32, (top + height).round() as i32]
    );
    assert_eq!(
        fixture.drawn_lines(rect)[1][0],
        left,
        "the click did not scroll the view"
    );
    // Shift+Right selects the second line's second glyph: the band covers exactly it.
    fixture.keys(
        &mut ime,
        [
            modifiers(true, false),
            named(NamedKey::ArrowRight),
            modifiers(false, false),
        ],
    );
    let band: Vec<_> = fixture
        .draw()
        .quads
        .iter()
        .filter(|quad| quad.texture == UiTexture::Solid && quad.colour == 0xafff_ffff)
        .map(|quad| quad.rect)
        .collect();
    assert_eq!(band.len(), 1, "{band:?}");
    assert_eq!(
        [band[0][0], band[0][1], band[0][2]],
        [left + glyph, top + height, left + 2.0 * glyph]
    );
    // Typing replaces the selected "e".
    fixture.keys(&mut ime, [typed("Z")]);
    assert_eq!(fixture.value(id), "abcdZfgh");

    // A last line that fills the entry exactly puts the caret on the right edge: it stays one pixel inside, and the
    // view does not scroll sideways by that pixel.
    let (mut fixture, id, [glyph, _, height]) =
        sized_entry("multi_line = true\nauto_scroll = true", 3.0, 2.0);
    let rect = fixture.tree().node(id).unwrap().rect;
    assert_eq!(rect[2] - rect[0], (3.0 * glyph).ceil() as i32);
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 12.0]);
    fixture.keys(&mut ime, [typed("abcdef")]);
    let lines = fixture.drawn_lines(rect);
    assert_eq!(
        lines.iter().map(|line| [line[0], line[1]]).collect::<Vec<_>>(),
        [[left, top], [left, top + height]],
        "{lines:?}"
    );
    assert_eq!(ime.areas.last().unwrap()[0], rect[2] - 1);
}

#[test] // T-UIS-04 (UIS-034, UIS-061): an inline composition is drawn underlined at the caret and does not count
// as text; Escape cancels it and drops its commit; ime_inline = false leaves it to a system window.
fn t_uis_04_composition_is_inline_until_committed_and_escape_drops_it() {
    let (mut fixture, id, [glyph, _, height]) = sized_entry("", 20.0, 1.5);
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 12.0]);
    fixture.keys(&mut ime, [typed("a")]);
    let composing = |text: &str, cursor| {
        KeyboardEvent::Text(TextEvent::CompositionUpdate {
            text: text.into(),
            cursor,
        })
    };
    let frame = fixture.keys(
        &mut ime,
        [
            KeyboardEvent::Text(TextEvent::CompositionStart),
            composing("kb", Some((1, 2))),
            // Typed characters and keys are swallowed while composing.
            typed("z"),
            named(NamedKey::Backspace),
        ],
    );
    assert_eq!(changed(&frame, id), 0);
    assert_eq!(fixture.value(id), "a");
    let underlines = |fixture: &mut Fixture| {
        let mut bars: Vec<_> = fixture
            .draw()
            .quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::Solid && quad.rect[3] - quad.rect[1] <= 2.0)
            .map(|quad| {
                (
                    quad.rect[3] - quad.rect[1],
                    quad.rect[0],
                    quad.rect[2] - quad.rect[0],
                )
            })
            .collect();
        bars.sort_by(|a, b| a.partial_cmp(b).unwrap());
        bars
    };
    // The composition underline, then the IME selection's thicker one under its second glyph.
    let left = 10.0 + glyph;
    assert_eq!(
        underlines(&mut fixture),
        [(1.0, left, 2.0 * glyph), (2.0, left + glyph, glyph)]
    );
    let bottom = fixture
        .draw()
        .quads
        .iter()
        .find(|quad| quad.texture == UiTexture::Solid && quad.rect[3] - quad.rect[1] == 1.0)
        .unwrap()
        .rect[3];
    assert_eq!(bottom, 10.0 + height);

    // With ime_inline off and a system window, nothing is drawn inline.
    ime.system_window = true;
    fixture.controls.settings.ime_inline = false;
    fixture.keys(&mut ime, []);
    assert!(underlines(&mut fixture).is_empty());
    ime.system_window = false;
    fixture.controls.settings.ime_inline = true;

    let frame = fixture.keys(
        &mut ime,
        [KeyboardEvent::Text(TextEvent::CompositionCommit("kb".into()))],
    );
    assert_eq!(changed(&frame, id), 1);
    assert_eq!(fixture.value(id), "akb");

    // Escape cancels: the input method is reset and the commit that follows is dropped.
    let before = ime.allowed.len();
    let frame = fixture.keys(
        &mut ime,
        [
            KeyboardEvent::Text(TextEvent::CompositionStart),
            composing("q", None),
            named(NamedKey::Escape),
            composing("qq", None),
            KeyboardEvent::Text(TextEvent::CompositionCommit("qq".into())),
        ],
    );
    assert!(frame.unhandled_keyboard.is_empty());
    assert_eq!(ime.allowed[before..], [false, true]);
    assert_eq!(fixture.value(id), "akb");
    // A cancelled composition leaves the value, and typing resumes at the caret.
    fixture.keys(
        &mut ime,
        [
            KeyboardEvent::Text(TextEvent::CompositionStart),
            composing("r", Some((0, 1))),
            KeyboardEvent::Text(TextEvent::CompositionCancel),
            typed("c"),
        ],
    );
    assert_eq!(fixture.value(id), "akbc");
    assert!(underlines(&mut fixture).is_empty());
}

#[test] // T-UIS-04 (UIS-034): replace_on_first_key, the selection band with black selected glyphs, and a placeholder.
fn t_uis_04_first_key_replaces_and_selection_draws_a_band() {
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "named"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 10, 190, 30]
text = { literal = "old" }
replace_on_first_key = true
[[root.children]]
id = "empty"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 40, 190, 60]
"#,
    );
    let [named_id, empty] = ["named", "empty"].map(|id| fixture.find(id));
    let [glyph, _, _] = fixture.metrics();
    let empty_rect = fixture.tree().node(empty).unwrap().rect;
    assert!(fixture.drawn_lines(empty_rect).is_empty());
    if let ControlState::Entry(entry) = &mut fixture.tree().node_mut(empty).unwrap().control {
        entry.placeholder = Some("hint".into());
    }
    let lines = fixture.drawn_lines(empty_rect);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0][2] - lines[0][0], 4.0 * glyph);

    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 20.0]);
    fixture.keys(&mut ime, [typed("n"), typed("ew")]);
    assert_eq!(fixture.value(named_id), "new");

    let glyphs = |fixture: &mut Fixture| {
        let list = fixture.draw();
        let band: Vec<_> = list
            .quads
            .iter()
            .filter(|quad| quad.texture == UiTexture::Solid && quad.colour == 0xafff_ffff)
            .map(|quad| quad.rect)
            .collect();
        let colours: Vec<_> = list
            .quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)) && quad.rect[1] < 30.0)
            .map(|quad| quad.colour)
            .collect();
        (band, colours)
    };
    assert_eq!(glyphs(&mut fixture), (vec![], vec![u32::MAX; 3]));
    fixture.keys(&mut ime, shortcut("a"));
    let (band, colours) = glyphs(&mut fixture);
    assert_eq!(band.len(), 1);
    assert_eq!(band[0][2] - band[0][0], 3.0 * glyph);
    assert_eq!(colours, [0xff00_0000; 3]);
    // Only the selected glyph turns black.
    fixture.keys(
        &mut ime,
        [
            named(NamedKey::End),
            modifiers(true, false),
            named(NamedKey::ArrowLeft),
            modifiers(false, false),
        ],
    );
    let (band, colours) = glyphs(&mut fixture);
    assert_eq!(band, [[10.0 + 2.0 * glyph, 10.0, 10.0 + 3.0 * glyph, band[0][3]]]);
    assert_eq!(colours, [u32::MAX, u32::MAX, 0xff00_0000]);
    // An unfocused entry draws no selection.
    fixture.click(&mut ime, [12.0, 50.0]);
    assert_eq!(glyphs(&mut fixture), (vec![], vec![u32::MAX; 3]));
}

#[test] // T-UIS-04 (UIS-034): a press places the caret at the nearest stop, a drag selects, Shift extends.
fn t_uis_04_pointer_places_the_caret_and_drags_a_selection() {
    let (mut fixture, id, [glyph, _, _]) = sized_entry("text = { literal = 'abcd' }", 20.0, 1.5);
    let mut ime = Ime::default();
    let at = |stop: f32| [10.0 + f64::from(stop * glyph) + 1.0, 15.0];
    fixture.pointer(&mut ime, at(1.0), press(), false);
    fixture.pointer(&mut ime, at(3.0), hold(), false);
    fixture.pointer(&mut ime, at(3.0), release(), false);
    // After the release, moving does not change the selection.
    fixture.pointer(&mut ime, at(4.0), MouseButtonState::default(), false);
    fixture.keys(&mut ime, [typed("Z")]);
    assert_eq!(fixture.value(id), "aZd");
    fixture.pointer(&mut ime, at(0.0), press(), true);
    fixture.pointer(&mut ime, at(0.0), release(), true);
    fixture.keys(&mut ime, [typed("Q")]);
    assert_eq!(fixture.value(id), "Qd");
    // A press past the end puts the caret at the end.
    fixture.click(&mut ime, at(15.0));
    fixture.keys(&mut ime, [typed("!")]);
    assert_eq!(fixture.value(id), "Qd!");
}

#[test] // T-UIS-04 (UIS-034, LAY-002, LAY-012): alignment, a text child's style and inset, and horizontal scrolling
// place the caret, whose rectangle goes to the input method.
fn t_uis_04_single_line_alignment_and_scroll_place_the_caret() {
    let mut fixture = Fixture::new(
        r#"
[[root.children]]
id = "centre"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 10, 110, 40]
text = { literal = "ab" }
align = "centre"
valign = "middle"
[[root.children]]
id = "right"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [10, 50, 110, 80]
text = { literal = "ab" }
align = "right"
valign = "bottom"
[[root.children]]
id = "styled"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [120, 10, 190, 40]
text = { literal = "ab" }
[[root.children.children]]
kind = "text"
font = { role = "ui", size = 10 }
rect = [10, 0, 50, 30]
align = "right"
[[root.children]]
id = "narrow"
kind = "entry"
font = { role = "ui", size = 10 }
rect = [120, 50, 150, 70]
"#,
    );
    let [glyph, _, height] = fixture.metrics();
    let mut ime = Ime::default();
    let mut caret = |fixture: &mut Fixture, point| {
        fixture.click(&mut ime, point);
        fixture.keys(&mut ime, [named(NamedKey::End)]);
        *ime.areas.last().unwrap()
    };
    let (g, h) = (glyph as i32, height as i32);
    let spare = 30 - h;
    let x = 10 + (100 - 2 * g) / 2 + 2 * g;
    assert_eq!(
        caret(&mut fixture, [12.0, 12.0]),
        [x, 10 + spare / 2, x + 1, 10 + spare / 2 + h]
    );
    // A caret at the right edge stays one pixel inside it.
    assert_eq!(caret(&mut fixture, [12.0, 52.0]), [109, 50 + spare, 110, 80]);
    assert_eq!(caret(&mut fixture, [125.0, 12.0]), [169, 10, 170, 10 + h]);
    // Typing past the right edge scrolls the line left and keeps the caret inside.
    caret(&mut fixture, [125.0, 52.0]);
    fixture.keys(&mut ime, [typed("abcdefgh")]);
    assert_eq!(ime.areas.last().unwrap()[0], 149);
    let mut lines = fixture.drawn_lines([120, 50, 150, 70]);
    lines.retain(|&[_, _, right, _]| right > 120.0);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0][2], 149.0, "the line ends at the caret");
    assert!(lines[0][0] < 120.0);
}

#[test] // STR-021: a right-to-left run is laid out in visual order with its caret stops mirrored, a grapheme no face
// covers whole still draws each character in one cluster, and mixed runs keep logical stops at their edges.
fn str_021_right_to_left_runs_and_uncovered_graphemes_keep_caret_stops() {
    let fixture = Fixture::new("");
    let font = cs_formats::layout::Font {
        role: "ui".into(),
        ..UI_FONT
    };
    let shape = |text: &str| fixture.controls.text.shape_line(&font, 1.0, text).unwrap();
    let stops = |text: &str| {
        shape(text)
            .measurement
            .carets
            .iter()
            .map(|caret| (caret.byte_offset, caret.x))
            .collect::<Vec<_>>()
    };
    let w = shape("A").measurement.width;

    // Two Hebrew letters (2 bytes each), uncovered by the face: the first is drawn on the right.
    let rtl = shape("\u{5d0}\u{5d1}");
    assert_eq!(rtl.measurement.width, 2.0 * w);
    assert_eq!(
        rtl.glyphs.iter().map(|glyph| glyph.cluster).collect::<Vec<_>>(),
        [2, 0]
    );
    assert_eq!(
        rtl.glyphs
            .iter()
            .map(|glyph| glyph.position[0])
            .collect::<Vec<_>>(),
        [0.0, w]
    );
    assert_eq!(stops("\u{5d0}\u{5d1}"), [(4, 0.0), (2, w), (0, 2.0 * w)]);

    // A left-to-right paragraph with a right-to-left run after "A": the run's logical start sits at its left
    // edge only as the end of "A"; inside the run, stops run right to left.
    assert_eq!(
        stops("A\u{5d0}\u{5d1}"),
        [(0, 0.0), (1, w), (5, w), (3, 2.0 * w), (1, 3.0 * w)]
    );

    // "A" with a combining acute that no face covers: both glyphs share one cluster and one grapheme, so the
    // only stops are its two edges.
    let marked = shape("A\u{301}");
    assert_eq!(marked.glyphs.len(), 2);
    assert!(marked.glyphs.iter().all(|glyph| glyph.cluster == 0));
    assert_eq!(stops("A\u{301}"), [(0, 0.0), (3, marked.measurement.width)]);
    assert!(marked.measurement.width >= w);
}

#[test] // T-UIS-02 (UIS-030 to UIS-038): right clicks, press-reporting controls, disabled and hidden captured
// buttons, and a horizontal scroll bar's wheel axis.
fn t_uis_02_press_reports_disabled_captures_and_horizontal_wheel() {
    let mut source = r#"
[[root.children]]
kind = "static"
id = "label"
rect = [40, 10, 60, 30]
[[root.children]]
kind = "button"
id = "push"
rect = [70, 10, 90, 30]
[[root.children]]
kind = "list"
id = "rows"
rect = [100, 10, 140, 40]
font = { role = "ui", size = 9 }
[[root.children]]
kind = "slider"
id = "level"
rect = [10, 50, 50, 58]
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children",
        "track",
        [0, 0, 40, 8],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children",
        "thumb",
        [0, 0, 8, 8],
        1,
        "green",
    ));
    source.push_str(
        "[[root.children]]\nkind = 'scrollbar'\nid = 'hbar'\nrect = [10, 70, 90, 78]\nvertical = false\n\
         [[root.children.children]]\nkind = 'slider'\nid = 'hslider'\nrect = [0, 0, 80, 8]\n",
    );
    source.push_str(&image_node(
        "root.children.children.children",
        "htrack",
        [0, 0, 80, 8],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children.children",
        "hthumb",
        [0, 0, 8, 8],
        1,
        "green",
    ));
    source.push_str(&image_node(
        "root.children",
        "picture",
        [10, 10, 30, 30],
        0,
        "red",
    ));
    let mut ui = Fixture::new(&source);
    let [label, push, rows, level, hbar, hslider, picture] = [
        "label",
        "push",
        "rows",
        "level",
        "hbar",
        "hbar/hslider",
        "picture",
    ]
    .map(|id| ui.find(id));
    for id in [picture, rows, level] {
        ui.tree().node_mut(id).unwrap().click_on_press = true;
    }
    ui.tree().node_mut(label).unwrap().right_click = true;
    list_state(ui.tree(), rows).set_rows(vec![Row::new("A"), Row::new("B")]);
    // The first frame takes the layout's texture holds.
    ui.step([190.0, 110.0], 0.0, MouseButtonState::default());

    let right = UiInput {
        cursor: Some(CursorPosition { x: 50.0, y: 20.0 }),
        right: press(),
        ..UiInput::default()
    };
    assert_eq!(ui.input(right, 0.0), [UiEvent::RightClick { node: label }]);
    // Without the flag, a right press on the label does nothing.
    ui.tree().node_mut(label).unwrap().right_click = false;
    let right = UiInput {
        cursor: Some(CursorPosition { x: 50.0, y: 20.0 }),
        right: press(),
        ..UiInput::default()
    };
    assert!(ui.input(right, 0.0).is_empty());
    assert_eq!(
        ui.step([20.0, 20.0], 0.0, press()),
        [UiEvent::Down { node: picture }]
    );
    ui.step([20.0, 20.0], 0.0, release());
    let events = ui.step([110.0, 12.0], 0.0, press());
    assert_eq!(events.last(), Some(&UiEvent::Click { node: rows }));
    assert!(events.contains(&UiEvent::SelectionChanged {
        node: rows,
        selected: Some(0)
    }));
    ui.step([110.0, 12.0], 0.0, release());
    let ControlState::Slider(state) = &mut ui.tree().node_mut(level).unwrap().control else {
        unreachable!()
    };
    state.set(0, 10, 0);
    let events = ui.step([45.0, 54.0], 0.0, press());
    assert_eq!(events.last(), Some(&UiEvent::Click { node: level }), "{events:?}");
    ui.step([45.0, 54.0], 0.0, release());

    // A button disabled while held drops its press: no click on release.
    assert_eq!(
        ui.step([80.0, 20.0], 0.0, press()),
        [UiEvent::Down { node: push }]
    );
    assert_eq!(ui.tree().node(push).unwrap().button_visual, ButtonVisual::Pressed);
    ui.tree().node_mut(push).unwrap().disabled = true;
    assert!(ui.step([80.0, 20.0], 0.0, hold()).is_empty());
    assert_eq!(ui.tree().node(push).unwrap().button_visual, ButtonVisual::Normal);
    ui.tree().node_mut(push).unwrap().disabled = false;
    assert!(ui.step([80.0, 20.0], 0.0, release()).is_empty());
    // So does a button hidden while held, whose capture ends at the next tick.
    ui.step([80.0, 20.0], 0.0, press());
    ui.tree().set_hidden(push, true);
    ui.step([80.0, 20.0], 0.0, hold());
    ui.tree().set_hidden(push, false);
    assert!(
        !ui.step([80.0, 20.0], 0.0, release())
            .contains(&UiEvent::Click { node: push })
    );
    // A press, hold and release left untouched clicks.
    ui.step([80.0, 20.0], 0.0, press());
    ui.step([80.0, 20.0], 0.0, hold());
    assert!(
        ui.step([80.0, 20.0], 0.0, release())
            .contains(&UiEvent::Click { node: push })
    );

    // A horizontal bar scrolls by the horizontal wheel when there is one, else by the vertical wheel.
    let ControlState::Slider(state) = &mut ui.tree().node_mut(hslider).unwrap().control else {
        unreachable!()
    };
    state.set(0, 10, 5);
    let wheel = |ui: &mut Fixture, wheel| {
        ui.input(
            UiInput {
                cursor: Some(CursorPosition { x: 50.0, y: 74.0 }),
                wheel,
                ..UiInput::default()
            },
            0.0,
        )
    };
    assert_eq!(
        wheel(&mut ui, [2.0, -1.0]),
        [
            UiEvent::ValueChanged {
                node: hslider,
                value: 3
            },
            UiEvent::ValueChanged { node: hbar, value: 3 }
        ]
    );
    assert_eq!(
        wheel(&mut ui, [0.0, 1.0]),
        [
            UiEvent::ValueChanged {
                node: hslider,
                value: 2
            },
            UiEvent::ValueChanged { node: hbar, value: 2 }
        ]
    );
}

#[test] // UIS-034: host text draws in the UI font, clipped on request.
fn uis_034_host_text_draws_in_the_ui_font_clipped_on_request() {
    let (mut fixture, _, [glyph, _, _]) = sized_entry("", 20.0, 1.5);
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 12.0]);
    let caret = |fixture: &mut Fixture| {
        fixture
            .draw()
            .quads
            .iter()
            .any(|quad| quad.texture == UiTexture::Solid && quad.rect[2] - quad.rect[0] == 1.0)
    };
    assert!(caret(&mut fixture));

    let font = cs_formats::layout::Font {
        role: "ui".into(),
        ..UI_FONT
    };
    let glyphs = |list: &UiDrawList| -> Vec<[f32; 4]> {
        list.quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            .map(|quad| quad.rect)
            .collect()
    };
    let mut list = UiDrawList::default();
    let options = cs_ui::text::TextDraw {
        origin: [0.0, 0.0],
        ..Default::default()
    };
    fixture
        .controls
        .draw_overlay_text(&mut list, &font, 1.0, "AAA", (options, None))
        .unwrap();
    let whole = glyphs(&list);
    assert_eq!(whole.len(), 3);
    let mut list = UiDrawList::default();
    let clip = [0.0, 0.0, 1.5 * glyph, 100.0];
    fixture
        .controls
        .draw_overlay_text(&mut list, &font, 1.0, "AAA", (options, Some(clip)))
        .unwrap();
    let clipped = glyphs(&list);
    assert_eq!(clipped.len(), 2);
    assert!(clipped.iter().all(|rect| rect[2] <= clip[2]));
    assert_eq!(clipped[0], whole[0]);

    // An information line is drawn with the two black shadow copies.
    let mut list = UiDrawList::default();
    fixture
        .controls
        .draw_information(&mut list, "A", [5.0, 5.0], 1.0)
        .unwrap();
    let colours: Vec<_> = list
        .quads
        .iter()
        .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
        .map(|quad| quad.colour)
        .collect();
    assert_eq!(colours.len(), 3);
    assert_eq!(colours.iter().filter(|&&colour| colour == u32::MAX).count(), 1);

    // The installed string lookup answers for the controls and the host alike.
    assert_eq!(
        fixture.controls.string(&"ui.sample".parse().unwrap()).as_deref(),
        Some("AB")
    );
    assert_eq!(fixture.controls.string(&"ui.other".parse().unwrap()), None);
}

#[test] // STR-030, UIS-034: a field's grapheme limit applies with its byte limit; a dialog can open fully selected.
fn str_030_grapheme_limit_and_select_all_on_open() {
    let (mut fixture, id, _) = sized_entry("text = { literal = 'ab' }", 20.0, 1.5);
    let mut ime = Ime::default();
    fixture.click(&mut ime, [12.0, 12.0]);
    if let ControlState::Entry(entry) = &mut fixture.tree().node_mut(id).unwrap().control {
        entry.set_max_graphemes(Some(4));
    }
    // "e" with two combining marks is one grapheme, stored composed (NFC).
    fixture.keys(&mut ime, [named(NamedKey::End), typed("e\u{304}\u{301}xyz")]);
    assert_eq!(fixture.value(id), "ab\u{1e17}x");
    let frame = fixture.keys(&mut ime, [typed("y")]);
    assert_eq!(changed(&frame, id), 0);
    // Opening selects the whole value, so the next character replaces it.
    let value = fixture.value(id);
    if let ControlState::Entry(entry) = &mut fixture.tree().node_mut(id).unwrap().control {
        entry.select_all(&value);
        entry.set_max_graphemes(None);
    }
    fixture.keys(&mut ime, [typed("new")]);
    assert_eq!(fixture.value(id), "new");
}

/// UIS-030 (Q-2041): a push button `create` at [10, 10, 30, 30] (normal red, pressed green, hover blue) and a button
/// `front` at [60, 10, 80, 30] after it in drawing order, so the walk (UIS-021) asks `front` first.
fn uis_030_panel(extra: &str) -> String {
    let mut source = r#"
[[root.children]]
kind = "button"
id = "create"
rect = [10, 10, 30, 30]
sounds = { hover = "sound/hover.ogg" }
"#
    .to_owned();
    for (role, asset) in ["red", "green", "blue", "grey"].into_iter().enumerate() {
        source.push_str(&image_node(
            "root.children.children",
            asset,
            [0, 0, 8, 8],
            role as u32,
            asset,
        ));
    }
    source.push_str(
        r#"
[[root.children]]
kind = "button"
id = "front"
rect = [60, 10, 80, 30]
"#,
    );
    source.push_str(extra);
    source
}

impl Fixture {
    /// The colour `create` draws and its visual.
    fn create_image(&mut self) -> (u32, ButtonVisual) {
        let id = self.find("create");
        let visual = self.tree().node(id).unwrap().button_visual;
        let list = self.draw();
        (self.canvas.pixel(&list, [12, 12]), visual)
    }
}

const CREATE_HOVER: (u32, ButtonVisual) = (BLUE, ButtonVisual::Hover);
const CREATE_NORMAL: (u32, ButtonVisual) = (RED, ButtonVisual::Normal);

/// Hovers `create`, then moves the cursor onto `front` and clicks it there in the same frame: `front` acts, so the
/// walk ends before `create` on the frame the cursor left it.
fn q2041_missed_leave() -> Fixture {
    let mut ui = Fixture::new(&uis_030_panel(""));
    let front = ui.find("front");
    assert_eq!(ui.create_image(), CREATE_NORMAL);
    assert!(
        ui.step([20.0, 20.0], 0.0, Default::default())
            .contains(&sound("sound/hover.ogg"))
    );
    assert_eq!(ui.create_image(), CREATE_HOVER);
    assert!(
        ui.step([70.0, 20.0], 0.0, press())
            .contains(&UiEvent::Down { node: front })
    );
    assert!(
        ui.step([70.0, 20.0], 0.0, release())
            .contains(&UiEvent::Click { node: front })
    );
    ui
}

#[test] // UIS-030: the leave seen by a pass that reaches the button gives the normal image.
fn uis_030_a_pass_that_reaches_the_button_as_the_cursor_crosses_out_gives_normal() {
    let mut ui = Fixture::new(&uis_030_panel(""));
    ui.step([20.0, 20.0], 0.0, Default::default());
    assert_eq!(ui.create_image(), CREATE_HOVER);
    // Nothing acts, so the walk reaches `create` with the previous cursor inside and this one outside.
    ui.step([100.0, 90.0], 0.0, Default::default());
    assert_eq!(ui.create_image(), CREATE_NORMAL);
}

#[test] // UIS-030 (Q-2041): a pass that ends at an earlier control misses the leave; the hover image stays.
fn q2041_a_pass_ending_at_an_earlier_control_misses_the_leave() {
    let mut ui = q2041_missed_leave();
    assert_eq!(ui.create_image(), CREATE_HOVER);
}

#[test] // UIS-030 (Q-2041): with the leave missed, passes that reach the button while the cursor stays outside keep it.
fn q2041_the_hover_stays_while_the_cursor_moves_around_outside() {
    let mut ui = q2041_missed_leave();
    for point in [
        [100.0, 90.0],
        [150.0, 40.0],
        [5.0, 100.0],
        [30.0, 30.0],
        [9.0, 20.0],
    ] {
        assert!(ui.step(point, 0.0, Default::default()).is_empty());
        assert_eq!(ui.create_image(), CREATE_HOVER, "{point:?}");
    }
}

#[test] // UIS-030 (Q-2041): the missed hover ends once the cursor crosses back in and out on reaching passes.
fn q2041_the_hover_resets_after_the_cursor_crosses_in_and_out_again() {
    let mut ui = q2041_missed_leave();
    ui.step([100.0, 90.0], 0.0, Default::default());
    // Back in: still the hover image, and no second hover sound (the button never left its hover).
    assert!(ui.step([20.0, 20.0], 0.0, Default::default()).is_empty());
    assert_eq!(ui.create_image(), CREATE_HOVER);
    ui.step([100.0, 90.0], 0.0, Default::default());
    assert_eq!(ui.create_image(), CREATE_NORMAL);
    // The next entry is a fresh one.
    assert!(
        ui.step([20.0, 20.0], 0.0, Default::default())
            .contains(&sound("sound/hover.ogg"))
    );
}

#[test] // UIS-030 (Q-2041), UIS-052: a message box that uses the mouse gives the windows no pass, so a leave then is missed.
fn q2041_a_box_that_uses_the_mouse_keeps_the_hover_beneath_it() {
    const BOX: &str = r#"
format = 1
design_size = [200, 120]
[root]
kind = "window"
id = "box"
rect = [0, 0, 60, 40]
[[root.children]]
kind = "button"
id = "ok"
rect = [20, 10, 40, 30]
"#;
    let mut ui = Fixture::with_box(&uis_030_panel(""), BOX);
    ui.step([20.0, 20.0], 0.0, Default::default());
    assert_eq!(ui.create_image(), CREATE_HOVER);
    ui.ui.messages.post(
        &ui.ui.windows,
        0,
        BoxRequest {
            role: "points_left".into(),
            text: "points left".into(),
            style: BoxStyle::Ok,
            ..BoxRequest::default()
        },
        BoxControls::default(),
    );
    let message = &ui.ui.messages.focused().unwrap().tree;
    let box_rect = message.node(message.root().unwrap()).unwrap().rect;
    // The box is centred: its `ok` button is at [90, 50, 110, 70]. The cursor reaches it and presses in one frame.
    assert_eq!(box_rect, [70, 40, 130, 80]);
    ui.step([100.0, 60.0], 0.0, press());
    assert_eq!(ui.create_image(), CREATE_HOVER);
    ui.step([100.0, 60.0], 0.0, release());
    assert!(ui.ui.messages.focused().is_none());
    for point in [[100.0, 60.0], [150.0, 40.0], [100.0, 90.0]] {
        ui.step(point, 0.0, Default::default());
        assert_eq!(ui.create_image(), CREATE_HOVER, "{point:?}");
    }
}

#[test] // UIS-039: a tree's row button keeps its hover rule: it is hovered only on frames the tree finds it under the cursor.
fn uis_030_a_tree_row_buttons_hover_is_unchanged() {
    let mut source = r#"
[[root.children]]
kind = "tree"
id = "tree"
rect = [5, 10, 150, 115]
[[root.children.children]]
kind = "tree_node"
id = "head"
rect = [0, 0, 0, 0]
[[root.children.children.children]]
kind = "tree_node"
id = "leaf"
rect = [0, 0, 0, 0]
"#
    .to_owned();
    for role in [0, 1] {
        source.push_str(&format!(
            "\n[[root.children.children.children]]\nkind='button'\nid='row_{role}'\nrole={role}\nrect=[0,0,23,23]\n"
        ));
    }
    source.push_str("\n[[root.children]]\nkind = 'button'\nid = 'front'\nrect = [160, 10, 190, 30]\n");
    let mut ui = Fixture::new(&source);
    let [head, leaf, row, front] =
        ["tree/head", "tree/head/leaf", "tree/head/row_1", "front"].map(|path| ui.find(path));
    for node in [head, leaf] {
        ui.tree().node_mut(node).unwrap().text = Some("AA".into());
    }
    if let ControlState::TreeNode(state) = &mut ui.tree().node_mut(head).unwrap().control {
        state.expanded = true;
    }
    let tree = ui.find("tree");
    let window = ui.ui.windows.window(ui.id).unwrap();
    let rows = ui.controls.tree_rows(&window.tree, tree);
    let (button, [l, t, r, b]) = rows[0].button.unwrap();
    assert_eq!(button, row);
    let inside = [f64::from(l + r) / 2.0, f64::from(t + b) / 2.0];
    ui.step(inside, 0.0, Default::default());
    assert_eq!(ui.tree().node(row).unwrap().button_visual, ButtonVisual::Hover);
    // The cursor leaves on a frame whose pass ends at `front`, before the tree: the row button is normal all the same.
    assert!(
        ui.step([170.0, 20.0], 0.0, press())
            .contains(&UiEvent::Down { node: front })
    );
    assert_eq!(ui.tree().node(row).unwrap().button_visual, ButtonVisual::Normal);
}

/// UIS-030 (Q-2043): `back` at [10, 10, 50, 50] and `front` at [30, 30, 70, 70], after it in drawing order so the
/// walk (UIS-021) asks it first; each with a hover sound of its own.
fn q2043_overlap() -> (Fixture, NodeId, NodeId) {
    let mut ui = Fixture::new(
        r#"
[[root.children]]
kind = "button"
id = "back"
rect = [10, 10, 50, 50]
sounds = { hover = "sound/back.ogg" }
[[root.children]]
kind = "button"
id = "front"
rect = [30, 30, 70, 70]
sounds = { hover = "sound/front.ogg" }
"#,
    );
    let [back, front] = ["back", "front"].map(|path| ui.find(path));
    (ui, back, front)
}

impl Fixture {
    fn visual(&mut self, id: NodeId) -> ButtonVisual {
        self.tree().node(id).unwrap().button_visual
    }
}

#[test] // UIS-030 (Q-2043): each button keeps its own hover, so two overlapping buttons both show it.
fn uis_030_q2043_two_overlapping_buttons_both_hover() {
    let (mut ui, back, front) = q2043_overlap();
    let events = ui.step([40.0, 40.0], 0.0, Default::default());
    assert!(events.contains(&sound("sound/front.ogg")), "{events:?}");
    assert!(events.contains(&sound("sound/back.ogg")), "{events:?}");
    assert_eq!(ui.visual(front), ButtonVisual::Hover);
    assert_eq!(ui.visual(back), ButtonVisual::Hover);
    // Out of `front` only: `front` leaves, `back` keeps its hover and plays nothing again.
    assert!(ui.step([20.0, 20.0], 0.0, Default::default()).is_empty());
    assert_eq!(ui.visual(front), ButtonVisual::Normal);
    assert_eq!(ui.visual(back), ButtonVisual::Hover);
    // Back into the overlap: only `front` enters afresh.
    assert_eq!(
        ui.step([40.0, 40.0], 0.0, Default::default()),
        [sound("sound/front.ogg")]
    );
    assert_eq!(ui.visual(front), ButtonVisual::Hover);
    assert_eq!(ui.visual(back), ButtonVisual::Hover);
}

#[test] // UIS-021, UIS-030 (Q-2043): a hover does not end the walk; acting does.
fn q2043_the_walk_continues_past_a_hover_and_stops_at_an_act() {
    let (mut ui, back, front) = q2043_overlap();
    // In the overlap: `front`, asked first, takes the hover without acting, so the walk goes on to `back`.
    let events = ui.step([40.0, 40.0], 0.0, Default::default());
    assert_eq!(events, [sound("sound/front.ogg"), sound("sound/back.ogg")]);
    // Still there, `front` already hovered: the walk again reaches `back`, whose leave it then sees.
    ui.step([45.0, 45.0], 0.0, Default::default());
    ui.step([60.0, 60.0], 0.0, Default::default());
    assert_eq!(ui.visual(front), ButtonVisual::Hover);
    assert_eq!(ui.visual(back), ButtonVisual::Normal);
    ui.step([40.0, 40.0], 0.0, Default::default());
    // A press in the overlap: `front` acts, so the walk ends there; `back` gets no press.
    let events = ui.step([40.0, 40.0], 0.0, press());
    let downs: Vec<_> = events
        .iter()
        .filter(|event| matches!(event, UiEvent::Down { .. }))
        .collect();
    assert_eq!(downs, [&UiEvent::Down { node: front }]);
    assert_eq!(ui.visual(front), ButtonVisual::Pressed);
    assert_eq!(ui.visual(back), ButtonVisual::Hover);
    let events = ui.step([40.0, 40.0], 0.0, release());
    assert!(events.contains(&UiEvent::Click { node: front }));
    assert!(!events.contains(&UiEvent::Click { node: back }));
}

#[test] // UIS-030 (Q-2088): hiding the window sets its hovered button back to normal; shown again, it stays normal until a
// pass reaches it with the cursor inside, and that pass shows hover again whether or not the cursor moved.
fn uis_030_q2088_a_hidden_window_shows_its_hovered_button_normal_again() {
    let mut ui = Fixture::new(&uis_030_panel(""));
    let window = ui.id;
    let hover = sound("sound/hover.ogg");
    assert!(ui.step([20.0, 20.0], 0.0, Default::default()).contains(&hover));
    assert_eq!(ui.create_image(), CREATE_HOVER);
    // The cursor leaves while the window is hidden, so no pass sees it cross out.
    assert!(ui.ui.windows.hide(window));
    ui.step([100.0, 90.0], 0.0, Default::default());
    assert!(ui.ui.windows.show(window, true));
    assert_eq!(ui.create_image(), CREATE_NORMAL);
    ui.step([100.0, 90.0], 0.0, Default::default());
    assert_eq!(ui.create_image(), CREATE_NORMAL);
    assert!(ui.step([20.0, 20.0], 0.0, Default::default()).contains(&hover));
    assert_eq!(ui.create_image(), CREATE_HOVER);
    // Under a resting cursor: normal once shown again, then hovered by the next pass, with its sound.
    assert!(ui.ui.windows.hide(window));
    assert!(ui.ui.windows.show(window, true));
    assert_eq!(ui.create_image(), CREATE_NORMAL);
    assert!(ui.step([20.0, 20.0], 0.0, Default::default()).contains(&hover));
    assert_eq!(ui.create_image(), CREATE_HOVER);
}

/// UIS-030 (Q-2088): group `outer` holds group `inner`, which holds the push buttons `deep` at [10, 10, 30, 30] and
/// `held` at [60, 10, 80, 30] and the toggle `toggle` at [110, 10, 130, 30], each drawing normal red, pressed green,
/// hover blue and disabled grey over its top-left 8 × 8 pixels.
fn q2088_groups() -> String {
    let mut source = r#"
[[root.children]]
kind = "window"
id = "outer"
rect = [0, 0, 200, 120]
[[root.children.children]]
kind = "window"
id = "inner"
rect = [0, 0, 200, 120]
"#
    .to_owned();
    for (id, left, mode) in [
        ("deep", 10, "push"),
        ("held", 60, "push"),
        ("toggle", 110, "toggle"),
    ] {
        source.push_str(&format!(
            "[[root.children.children.children]]\nkind = 'button'\nid = '{id}'\nrect = [{left}, 10, {}, 30]\n\
             mode = '{mode}'\nsounds = {{ hover = 'sound/{id}.ogg' }}\n",
            left + 20
        ));
        for (role, asset) in ["red", "green", "blue", "grey"].into_iter().enumerate() {
            source.push_str(&image_node(
                "root.children.children.children.children",
                &format!("{id}_{asset}"),
                [0, 0, 8, 8],
                role as u32,
                asset,
            ));
        }
    }
    source
}

impl Fixture {
    /// The colour a [`q2088_groups`] button draws and its visual.
    fn q2088_image(&mut self, id: &str) -> (u32, ButtonVisual) {
        let node = self.find(&format!("outer/inner/{id}"));
        let left = self.tree().node(node).unwrap().rect[0];
        let visual = self.visual(node);
        let list = self.draw();
        (self.canvas.pixel(&list, [left + 2, 12]), visual)
    }

    fn checked(&mut self, id: NodeId) -> bool {
        match &self.tree().node(id).unwrap().control {
            ControlState::Button(button) => button.checked(),
            _ => panic!("button"),
        }
    }
}

#[test] // UIS-030 (Q-2088): hiding a group sets every push button inside it, at any depth, back to normal: a hover
// whose leave was missed and a press both end, and the shown group draws them normal until a pass reaches them.
fn uis_030_q2088_hiding_a_group_sets_its_buttons_back_to_normal_at_any_depth() {
    let mut ui = Fixture::new(&q2088_groups());
    let (outer, held) = (ui.find("outer"), ui.find("outer/inner/held"));
    ui.step([20.0, 20.0], 0.0, Default::default());
    // Onto `held` and press in one frame: `held`, asked first, acts, so the pass ends before `deep` sees the leave.
    assert!(
        ui.step([70.0, 20.0], 0.0, press())
            .contains(&UiEvent::Down { node: held })
    );
    assert_eq!(ui.q2088_image("deep"), (BLUE, ButtonVisual::Hover));
    assert_eq!(ui.q2088_image("held"), (GREEN, ButtonVisual::Pressed));
    ui.tree().set_hidden(outer, true);
    let [deep, held_node] = ["deep", "held"].map(|id| ui.find(&format!("outer/inner/{id}")));
    assert_eq!(ui.visual(deep), ButtonVisual::Normal);
    assert_eq!(ui.visual(held_node), ButtonVisual::Normal);
    ui.tree().set_hidden(outer, false);
    // The colours show the hover and the press themselves are gone, not only the visuals.
    assert_eq!(ui.q2088_image("deep"), CREATE_NORMAL);
    assert_eq!(ui.q2088_image("held"), CREATE_NORMAL);
    // The release away from both clicks nothing, and both stay normal.
    let events = ui.step([150.0, 90.0], 0.0, release());
    assert!(!events.contains(&UiEvent::Click { node: held }), "{events:?}");
    assert_eq!(ui.q2088_image("deep"), CREATE_NORMAL);
    assert_eq!(ui.q2088_image("held"), CREATE_NORMAL);
    // Back over `deep` at rest: the next pass hovers it, with its sound.
    assert!(
        ui.step([20.0, 20.0], 0.0, Default::default())
            .contains(&sound("sound/deep.ogg"))
    );
    assert_eq!(ui.q2088_image("deep"), (BLUE, ButtonVisual::Hover));
}

#[test] // UIS-030 (Q-2088): the hide rule reaches the buttons inside the hidden control; a button hidden itself keeps
// its own state (the hidden control's own state aside).
fn uis_030_q2088_hiding_a_button_itself_leaves_its_own_state() {
    let mut ui = Fixture::new(&q2088_groups());
    let deep = ui.find("outer/inner/deep");
    ui.step([20.0, 20.0], 0.0, Default::default());
    assert_eq!(ui.visual(deep), ButtonVisual::Hover);
    ui.tree().set_hidden(deep, true);
    ui.tree().set_hidden(deep, false);
    assert_eq!(ui.q2088_image("deep"), (BLUE, ButtonVisual::Hover));
}

#[test] // UIS-030 (Q-2088): a checked toggle stays checked and drawn pressed across hiding and showing its group or its
// window.
fn uis_030_q2088_a_checked_toggle_stays_checked_and_pressed_across_a_hide() {
    let mut ui = Fixture::new(&q2088_groups());
    let (window, outer, inner, toggle) = (
        ui.id,
        ui.find("outer"),
        ui.find("outer/inner"),
        ui.find("outer/inner/toggle"),
    );
    ui.step([120.0, 20.0], 0.0, press());
    assert!(
        ui.step([120.0, 20.0], 0.0, release())
            .contains(&UiEvent::Toggled {
                node: toggle,
                checked: true
            })
    );
    for hide in ["outer", "inner", "window"] {
        // Hovered (the cursor rests on it) and resting elsewhere.
        for point in [[120.0, 20.0], [150.0, 90.0]] {
            ui.step(point, 0.0, Default::default());
            assert!(ui.checked(toggle));
            assert_eq!(ui.q2088_image("toggle"), (GREEN, ButtonVisual::Pressed));
            match hide {
                "window" => {
                    assert!(ui.ui.windows.hide(window));
                    assert!(ui.ui.windows.show(window, true));
                }
                _ => {
                    let group = if hide == "outer" { outer } else { inner };
                    ui.tree().set_hidden(group, true);
                    ui.tree().set_hidden(group, false);
                }
            }
            assert!(ui.checked(toggle), "{hide} {point:?}");
            assert_eq!(
                ui.q2088_image("toggle"),
                (GREEN, ButtonVisual::Pressed),
                "{hide} {point:?}"
            );
        }
    }
}

/// UIS-051: a box layout whose `ok` button (normal red, pressed green, hover blue) carries hover and click sounds,
/// and whose `help` button, after it in drawing order, is asked first. Centred in the 200×120 viewport the box is
/// at [70, 40, 130, 80], `ok` at [90, 50, 110, 70] and `help` at [112, 50, 128, 70].
fn uis_051_box_layout() -> String {
    let mut source = r#"
format = 1
design_size = [200, 120]
[root]
kind = "window"
id = "box"
rect = [0, 0, 60, 40]
[[root.children]]
kind = "button"
id = "ok"
rect = [20, 10, 40, 30]
sounds = { hover = "sound/box-hover.ogg", click = "sound/click.ogg" }
"#
    .to_owned();
    for (role, asset) in ["red", "green", "blue", "grey"].into_iter().enumerate() {
        source.push_str(&image_node(
            "root.children.children",
            asset,
            [0, 0, 20, 20],
            role as u32,
            asset,
        ));
    }
    source.push_str(
        r#"
[[root.children]]
kind = "button"
id = "help"
rect = [42, 10, 58, 30]
"#,
    );
    source
}

/// A panel button `beneath` at [85, 45, 115, 75], under the box's `ok`, with the same click sound.
const BENEATH: &str = r#"
[[root.children]]
kind = "button"
id = "beneath"
rect = [85, 45, 115, 75]
sounds = { click = "sound/click.ogg" }
"#;

fn uis_051_fixture(style: BoxStyle) -> Fixture {
    let mut ui = Fixture::with_box(BENEATH, &uis_051_box_layout());
    ui.ui.messages.post(
        &ui.ui.windows,
        0,
        BoxRequest {
            role: "question".into(),
            text: "a question".into(),
            style,
            ..BoxRequest::default()
        },
        BoxControls::default(),
    );
    // The first frame's texture holds, away from every control.
    ui.step([5.0, 5.0], 0.0, Default::default());
    ui
}

impl Fixture {
    fn box_node(&self, path: &str) -> NodeId {
        let tree = &self.ui.messages.focused().unwrap().tree;
        tree.find(path.split('/')).unwrap()
    }

    /// The colour the box's `ok` draws and its visual.
    fn ok_image(&mut self) -> (u32, ButtonVisual) {
        let id = self.box_node("ok");
        let visual = self
            .ui
            .messages
            .focused()
            .unwrap()
            .tree
            .node(id)
            .unwrap()
            .button_visual;
        let list = self.draw();
        (self.canvas.pixel(&list, [92, 52]), visual)
    }
}

fn answered(answer: BoxAnswer) -> UiEvent {
    UiEvent::BoxAnswered {
        role: "question".into(),
        answer,
        text: None,
    }
}

const OK_NORMAL: (u32, ButtonVisual) = (RED, ButtonVisual::Normal);
const OK_HOVER: (u32, ButtonVisual) = (BLUE, ButtonVisual::Hover);
const OK_PRESSED: (u32, ButtonVisual) = (GREEN, ButtonVisual::Pressed);

#[test] // UIS-030, UIS-051 (Q-2043): a box's answer button is a push button with its layout's hover and pressed images
// and its hover and click sounds; a release over it answers, and its own button events stay inside the box.
fn uis_051_box_buttons_show_hover_and_pressed_images_and_play_their_sounds() {
    let mut ui = uis_051_fixture(BoxStyle::Ok);
    assert_eq!(ui.ok_image(), OK_NORMAL);
    assert_eq!(
        ui.step([100.0, 60.0], 0.0, Default::default()),
        [sound("sound/box-hover.ogg")]
    );
    assert_eq!(ui.ok_image(), OK_HOVER);
    assert_eq!(ui.step([100.0, 60.0], 0.0, press()), [sound("sound/click.ogg")]);
    assert_eq!(ui.ok_image(), OK_PRESSED);
    // Held outside the button: the press ends (Q-2502), and the box keeps the mouse.
    assert!(ui.step([75.0, 45.0], 0.0, hold()).is_empty());
    assert_eq!(ui.ok_image(), OK_NORMAL);
    // Back over it, still held: normal until held there for `ui.repeat_delay`, then pressed again.
    ui.step([100.0, 60.0], 0.0, hold());
    assert_eq!(ui.ok_image(), OK_NORMAL);
    ui.step([100.0, 60.0], 0.5, hold());
    assert_eq!(ui.ok_image(), OK_PRESSED);
    // Released over it: the answer, and no button event (the closed box also lets its textures go).
    let mut events = ui.step([100.0, 60.0], 0.0, release());
    events.retain(|event| !matches!(event, UiEvent::TextureHold { .. }));
    assert_eq!(events, [answered(BoxAnswer::Ok)]);
    assert!(ui.ui.messages.focused().is_none());
}

#[test] // UIS-030, UIS-051 (Q-2043): a box button's leave is edge-triggered too: a box pass ending at an earlier
// control misses it, and the hover image stays until a reaching pass sees the cursor cross out again.
fn uis_051_box_button_leave_is_edge_triggered() {
    let mut ui = uis_051_fixture(BoxStyle::Ok);
    let help = ui.box_node("help");
    ui.step([100.0, 60.0], 0.0, Default::default());
    assert_eq!(ui.ok_image(), OK_HOVER);
    // A reaching pass as the cursor crosses out gives the normal image.
    ui.step([80.0, 75.0], 0.0, Default::default());
    assert_eq!(ui.ok_image(), OK_NORMAL);
    ui.step([100.0, 60.0], 0.0, Default::default());
    assert_eq!(ui.ok_image(), OK_HOVER);
    // Onto `help` with a press in one frame: `help` acts first, so the pass misses `ok`'s leave.
    assert!(
        ui.step([120.0, 60.0], 0.0, press())
            .contains(&UiEvent::Down { node: help })
    );
    ui.step([120.0, 60.0], 0.0, release());
    for point in [[120.0, 60.0], [80.0, 75.0], [125.0, 45.0]] {
        ui.step(point, 0.0, Default::default());
        assert_eq!(ui.ok_image(), OK_HOVER, "{point:?}");
    }
    // In and out again on reaching passes: normal.
    assert!(ui.step([100.0, 60.0], 0.0, Default::default()).is_empty());
    ui.step([80.0, 75.0], 0.0, Default::default());
    assert_eq!(ui.ok_image(), OK_NORMAL);
}

#[test] // UIS-051 (Q-2043): Enter and Escape answer by style as before, whatever the buttons' hover or press.
fn uis_051_box_keyboard_answers_are_unchanged() {
    let key = |key| UiInput {
        cursor: Some(CursorPosition { x: 100.0, y: 60.0 }),
        keyboard: vec![named(key)],
        left: hold(),
        ..UiInput::default()
    };
    for (style, name, answer) in [
        (BoxStyle::Ok, NamedKey::Enter, BoxAnswer::Ok),
        (BoxStyle::Ok, NamedKey::Escape, BoxAnswer::Ok),
        (BoxStyle::YesNo, NamedKey::Enter, BoxAnswer::Yes),
        (BoxStyle::YesNo, NamedKey::Escape, BoxAnswer::No),
    ] {
        let mut ui = uis_051_fixture(style);
        // `ok` hovered and held down (or, for yes/no, hidden) when the key comes.
        ui.step([100.0, 60.0], 0.0, press());
        let events = ui.input(key(name), 0.0);
        assert!(
            events.contains(&answered(answer)),
            "{style:?} {name:?}: {events:?}"
        );
        assert!(ui.ui.messages.focused().is_none());
    }
}

#[test] // UIS-052 (Q-2047): a click on a box's `ok` answers it and does not reach the window's control beneath: the box
// takes the mouse, so the windows get none.
fn uis_052_a_click_on_a_box_button_does_not_reach_the_window_beneath() {
    let mut ui = uis_051_fixture(BoxStyle::Ok);
    let beneath = ui.find("beneath");
    let events = ui.step([100.0, 60.0], 0.0, press());
    assert!(!events.contains(&UiEvent::Down { node: beneath }), "{events:?}");
    assert_eq!(ui.ok_image(), OK_PRESSED);
    assert_eq!(ui.visual(beneath), ButtonVisual::Normal);
    let events = ui.step([100.0, 60.0], 0.0, release());
    assert!(events.contains(&answered(BoxAnswer::Ok)), "{events:?}");
    assert!(!events.contains(&UiEvent::Click { node: beneath }), "{events:?}");
    assert_eq!(ui.visual(beneath), ButtonVisual::Normal);
}

/// Q-2045: two child windows apart, as a create window's groups are. `group_a` [0, 0, 60, 120] holds `go` at
/// [10, 10, 40, 30] (normal red, pressed green, hover blue) and `stray`, drawn outside it at [70, 80, 100, 110];
/// `group_b` [140, 0, 200, 120] holds `arrow` at [150, 10, 190, 30].
fn q2045_groups() -> String {
    let mut source = r#"
[[root.children]]
kind = "window"
id = "group_a"
rect = [0, 0, 60, 120]
[[root.children.children]]
kind = "button"
id = "go"
rect = [10, 10, 40, 30]
"#
    .to_owned();
    for (role, asset) in ["red", "green", "blue", "grey"].into_iter().enumerate() {
        source.push_str(&image_node(
            "root.children.children.children",
            asset,
            [0, 0, 8, 8],
            role as u32,
            asset,
        ));
    }
    source.push_str(
        r#"
[[root.children.children]]
kind = "button"
id = "stray"
rect = [70, 80, 100, 110]
sounds = { hover = "sound/stray.ogg" }
[[root.children]]
kind = "window"
id = "group_b"
rect = [140, 0, 200, 120]
[[root.children.children]]
kind = "button"
id = "arrow"
rect = [10, 10, 50, 30]
"#,
    );
    source
}

#[test] // UIS-021, UIS-030 (Q-2045): on the frame the cursor leaves a group, last frame's cursor is still inside it, so
// the walk enters the group and a button the cursor crossed out of gets its leave.
fn uis_021_q2045_the_walk_enters_a_group_on_the_frame_the_cursor_leaves_it() {
    let mut ui = Fixture::new(&q2045_groups());
    let go = ui.find("group_a/go");
    ui.step([20.0, 20.0], 0.0, Default::default());
    assert_eq!(ui.visual(go), ButtonVisual::Hover);
    // Out of `group_a` in one frame, onto nothing.
    assert!(ui.step([100.0, 60.0], 0.0, Default::default()).is_empty());
    assert_eq!(ui.visual(go), ButtonVisual::Normal);
}

#[test] // UIS-021 (Q-2045): once neither this frame's nor last frame's cursor is inside a group, nothing inside it is
// asked: a button drawn outside the group keeps the hover it took on the leave frame, takes no press, and sees no leave.
fn uis_021_q2045_a_group_neither_cursor_is_in_is_not_asked() {
    let mut ui = Fixture::new(&q2045_groups());
    let [go, stray] = ["group_a/go", "group_a/stray"].map(|path| ui.find(path));
    ui.step([20.0, 20.0], 0.0, Default::default());
    // The leave frame: `go` leaves and `stray`, under the cursor, enters.
    assert_eq!(
        ui.step([85.0, 95.0], 0.0, Default::default()),
        [sound("sound/stray.ogg")]
    );
    assert_eq!(ui.visual(go), ButtonVisual::Normal);
    assert_eq!(ui.visual(stray), ButtonVisual::Hover);
    // Next frame: both cursors outside `group_a`.
    assert!(ui.step([86.0, 96.0], 0.0, press()).is_empty());
    assert_eq!(ui.visual(stray), ButtonVisual::Hover);
    assert!(ui.step([86.0, 96.0], 0.0, release()).is_empty());
    // Off `stray` and away: no pass reaches it, so it keeps the hover.
    assert!(ui.step([130.0, 100.0], 0.0, Default::default()).is_empty());
    assert!(ui.step([120.0, 10.0], 0.0, Default::default()).is_empty());
    assert_eq!(ui.visual(stray), ButtonVisual::Hover);
}

#[test] // UIS-021 (Q-2045): a press on a control drawn outside its group, reached from outside the group, does not
// reach it.
fn uis_021_q2045_a_press_outside_a_group_does_not_reach_a_control_drawn_outside_it() {
    let mut ui = Fixture::new(&q2045_groups());
    let stray = ui.find("group_a/stray");
    ui.step([130.0, 100.0], 0.0, Default::default());
    assert!(ui.step([85.0, 95.0], 0.0, Default::default()).is_empty());
    assert!(ui.step([85.0, 95.0], 0.0, press()).is_empty());
    assert!(ui.step([85.0, 95.0], 0.0, release()).is_empty());
    assert_eq!(ui.visual(stray), ButtonVisual::Normal);
}

#[test] // UIS-021 (Q-2045): a control holding the mouse is asked whatever its group: a slider dragged out of its group
// follows the cursor on frames neither cursor is inside the group, and the drag ends on the release there.
fn uis_021_q2045_a_held_control_follows_the_cursor_outside_its_group() {
    let mut source = r#"
[[root.children]]
kind = "window"
id = "pane"
rect = [0, 0, 60, 30]
[[root.children.children]]
kind = "slider"
id = "slider"
rect = [10, 10, 50, 18]
"#
    .to_owned();
    source.push_str(&image_node(
        "root.children.children.children",
        "track",
        [0, 0, 40, 8],
        0,
        "grey",
    ));
    source.push_str(&image_node(
        "root.children.children.children",
        "thumb",
        [0, 0, 8, 8],
        1,
        "green",
    ));
    let mut ui = Fixture::new(&source);
    let slider = ui.find("pane/slider");
    let ControlState::Slider(state) = &mut ui.tree().node_mut(slider).unwrap().control else {
        unreachable!()
    };
    state.set(10, 30, 10);
    let changed = |events: &[UiEvent]| -> Vec<i32> {
        events
            .iter()
            .filter_map(|event| match event {
                UiEvent::ValueChanged { node, value } if *node == slider => Some(*value),
                _ => None,
            })
            .collect()
    };
    // Grab the thumb, then drag out of `pane` and below it.
    assert!(changed(&ui.step([12.0, 12.0], 0.0, press())).is_empty());
    assert_eq!(changed(&ui.step([90.0, 100.0], 0.0, hold())), [30]);
    // Neither cursor inside `pane` now: the slider still follows.
    let back = changed(&ui.step([30.0, 100.0], 0.0, hold()));
    assert_eq!(back.len(), 1, "{back:?}");
    assert!(back[0] < 30, "{back:?}");
    assert!(changed(&ui.step([30.0, 100.0], 0.0, release())).is_empty());
    // The release ended the drag: moving on changes nothing.
    assert!(changed(&ui.step([90.0, 100.0], 0.0, hold())).is_empty());
}
