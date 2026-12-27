#![allow(clippy::unwrap_used)]

use std::{collections::BTreeSet, fs, path::PathBuf};

use cs_formats::layout::{
    self, Layout, Rect,
    registry::{self, Anchor, AnchorEdge, Placement, WindowLayout},
};
use cs_ui::{
    draw::UiFilter,
    placement::{UiScale, place_root},
    windows::WindowManager,
};

fn panel(rect: Rect) -> Layout {
    let [l, t, r, b] = rect;
    layout::read(
        format!(
            r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [{l}, {t}, {r}, {b}]
drag = [12, 18, 122, 42]
[[root.children]]
kind = "window"
id = "group"
rect = [7, 9, 17, 29]
[[root.children.children]]
kind = "button"
id = "action"
rect = [-2, 4, 8, 15]
hit = [-3, 3, 10, 16]
"#
        )
        .as_bytes(),
    )
    .unwrap()
}

#[test]
fn t_lay_03_scaled_windows_use_design_edges_fonts_and_filter_on_resize() {
    let registry = registry::read(
        br#"
[top]
layout = "ui/top.cslayout"
place = { scaled = { fonts = true } }
[middle]
layout = "ui/middle.cslayout"
place = { scaled = {} }
[bottom]
layout = "ui/bottom.cslayout"
place = { scaled = { fonts = false } }
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [1024, 768], UiScale::default()).unwrap();
    let roots = [[0, 0, 1024, 101], [0, 127, 1024, 271], [0, 667, 1024, 768]];
    let placed = ["top", "middle", "bottom"].map(|name| {
        let index = ["top", "middle", "bottom"]
            .iter()
            .position(|&row| row == name)
            .unwrap();
        let top = roots[index][1];
        let bottom = roots[index][3];
        let layout = layout::read(
            format!(
                r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [0, {top}, 1024, {bottom}]
[[root.children]]
kind = "window"
id = "group"
rect = [5, 7, 17, 23]
[[root.children.children]]
kind = "image"
id = "image"
rect = [-8, 6, 13, 19]
texture = "ui/example.ktx2"
[[root.children.children]]
kind = "text"
id = "label"
rect = [2, 3, 19, 29]
font = {{ role = "ui", size = 9.0 }}
"#
            )
            .as_bytes(),
        )
        .unwrap();
        windows.insert_layout(format!("ui/{name}.cslayout"), layout);
        windows.create(name, 0).unwrap()
    });

    for viewport in [[1920, 1080], [2560, 1440], [1024, 768], [801, 941]] {
        let [width, height] = viewport.map(|side| side as i32);
        let rect = |[l, t, r, b]: Rect| {
            [
                l * width / 1024,
                t * height / 768,
                r * width / 1024,
                b * height / 768,
            ]
        };
        for setting in [1.0, 2.0] {
            windows.resize(viewport, UiScale::resolve(Some(setting), 1.0));
            for (index, id) in placed.into_iter().enumerate() {
                let window = windows.window(id).unwrap();
                let top = roots[index][1];
                assert_eq!(window.rect(), rect(roots[index]));
                let tree = &window.tree;
                let image = tree.find(["group", "image"]).unwrap();
                assert_eq!(tree.node(image).unwrap().rect, rect([-3, top + 13, 18, top + 26]));
                let expected_filter = if viewport == [1024, 768] {
                    UiFilter::Point
                } else {
                    UiFilter::Linear
                };
                assert_eq!(
                    tree.image_quad(image, 0xffff_ffff).unwrap().filter,
                    expected_filter
                );
                let label = tree.node(tree.find(["group", "label"]).unwrap()).unwrap();
                let layout::NodeKind::Text(spec) = &label.kind else {
                    unreachable!()
                };
                let pixels = if index == 0 {
                    (12 * width / 1024).max(12 * height / 768)
                } else {
                    12
                };
                assert_eq!(spec.font.size, pixels as f32 * 0.75);
            }
        }
    }
}

#[test] // T-LAY-03 (LAY-041, LAY-050, LAY-051)
fn t_lay_03_places_every_rule_at_each_viewport_and_scale() {
    let registry = registry::read(
        br#"
[file]
layout = "ui/base.cslayout"
[centred]
layout = "ui/base.cslayout"
place = { centre = { offset = [8, -4] } }
[centred_on_control]
layout = "ui/base.cslayout"
place = "centre"
centre_on = "group/action"
[recenter]
layout = "ui/base.cslayout"
place = { centre_on_show = { offset = [-8, 4] } }
[screen]
layout = "ui/base.cslayout"
place = "full_viewport"
[edge]
layout = "ui/base.cslayout"
place = { anchor = { edge = "bottom-right", offset = [-8, -4] } }
[above]
layout = "ui/base.cslayout"
place = { anchor = { edge = "top-right", offset = [-8, -4], after = "edge" } }
[wide]
layout = { 7 = "ui/base.cslayout" }
place = { by_width = [{ min_width = 2200, layout = "ui/huge.cslayout" }, { min_width = 1600, layout = "ui/wide.cslayout" }] }
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [1024, 768], UiScale::default()).unwrap();
    windows.insert_layout("ui/base.cslayout".into(), panel([12, 18, 212, 118]));
    windows.insert_layout("ui/wide.cslayout".into(), panel([0, 0, 300, 180]));
    windows.insert_layout("ui/huge.cslayout".into(), panel([0, 0, 1400, 250]));

    // Create the dependent window before the anchor target.
    let above = windows.create("above", 7).unwrap();
    let edge = windows.create("edge", 7).unwrap();
    let file = windows.create("file", 7).unwrap();
    let centre = windows.create("centred", 7).unwrap();
    let centre_on = windows.create("centred_on_control", 7).unwrap();
    let recenter = windows.create("recenter", 7).unwrap();
    let screen = windows.create("screen", 7).unwrap();
    let wide = windows.create("wide", 7).unwrap();

    for (width, height, variant_width, variant_height, asset) in [
        (1024, 768, 200, 100, "ui/base.cslayout"),
        (1920, 1080, 300, 180, "ui/wide.cslayout"),
        (2560, 1440, 1400, 250, "ui/huge.cslayout"),
    ] {
        for s in [1, 2] {
            let scale = UiScale::resolve(Some(f64::from(s)), 3.0);
            windows.resize([width as u32, height as u32], scale);
            let w = 200 * s;
            let h = 100 * s;
            let cx = (width - w) / 2;
            let cy = (height - h) / 2;
            let vx = ((width - variant_width * s) / 2).max(0);
            let vy = (height - variant_height * s) / 2;
            let rect = |x, y, w, h| [x, y, x + w, y + h];
            for (id, expected) in [
                (file, rect(12 * s, 18 * s, w, h)),
                (centre, rect(cx + 8 * s, cy - 4 * s, w, h)),
                (centre_on, rect((width - 10 * s) / 2, (height - 11 * s) / 2, w, h)),
                (recenter, rect(cx - 8 * s, cy + 4 * s, w, h)),
                (screen, [0, 0, width, height]),
                (edge, rect(width - w - 8 * s, height - h - 4 * s, w, h)),
                (above, rect(width - w - 16 * s, height - 2 * h - 8 * s, w, h)),
                (wide, rect(vx, vy, variant_width * s, variant_height * s)),
            ] {
                let window = windows.window(id).unwrap();
                assert_eq!(
                    window.rect(),
                    expected,
                    "{} at {width}×{height}, scale {s}",
                    window.name()
                );
                let tree = &window.tree;
                let root = tree.node(tree.root().unwrap()).unwrap();
                assert_eq!(root.rect, expected);
                let [x, y, _, _] = expected;
                let [drag_x, drag_y] = if id == wide && variant_width != 200 {
                    [x + 12 * s, y + 18 * s]
                } else {
                    [x, y]
                };
                assert_eq!(root.drag, Some(rect(drag_x, drag_y, 110 * s, 24 * s)));
                let action = tree.node(tree.find(["GROUP", "ACTION"]).unwrap()).unwrap();
                assert_eq!(action.rect, rect(x + 5 * s, y + 13 * s, 10 * s, 11 * s));
                assert_eq!(action.hit, Some(rect(x + 4 * s, y + 12 * s, 13 * s, 13 * s)));
            }
            assert_eq!(windows.window(wide).unwrap().layout_asset(), Some(asset));
            assert_eq!(
                scale.filter(),
                if s == 1 { UiFilter::Point } else { UiFilter::Linear }
            );

            assert!(windows.show(centre, true));
            assert!(windows.show(recenter, true));
            windows.move_to(centre, [3, 4]);
            windows.move_to(recenter, [5, 6]);
            for id in [centre, recenter] {
                assert!(windows.hide(id));
                assert!(windows.show(id, true));
            }
            assert_eq!(windows.window(centre).unwrap().rect(), rect(3, 4, w, h));
            assert_eq!(
                windows.window(recenter).unwrap().rect(),
                rect(cx - 8 * s, cy + 4 * s, w, h)
            );
            windows.hide(centre);
            windows.hide(recenter);
        }
    }
}

#[test] // T-LAY-03 (LAY-041): the nested reference supplies size and each axis truncates toward zero.
fn t_lay_03_centres_using_only_the_controls_size() {
    let registry = registry::read(
        br#"
[centre]
layout = 'ui/panel.cslayout'
place = 'centre'
centre_on = 'GROUP/Action'
[show]
layout = 'ui/panel.cslayout'
place = 'centre_on_show'
centre_on = 'group/action'
[root]
layout = 'ui/panel.cslayout'
place = 'centre'
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [101, 102], UiScale::default()).unwrap();
    windows.insert_layout("ui/panel.cslayout".into(), panel([12, 18, 212, 118]));
    let centre = windows.create("centre", 0).unwrap();
    let show = windows.create("show", 0).unwrap();
    let root = windows.create("root", 0).unwrap();
    for (viewport, expected, root_expected) in [
        ([100, 101], [45, 45, 245, 145], [-50, 0, 150, 100]),
        ([101, 102], [45, 45, 245, 145], [-49, 1, 151, 101]),
        ([9, 8], [0, -1, 200, 99], [-95, -46, 105, 54]),
    ] {
        windows.resize(viewport, UiScale::default());
        assert_eq!(windows.window(root).unwrap().rect(), root_expected);
        for id in [centre, show] {
            assert_eq!(windows.window(id).unwrap().rect(), expected);
            let tree = &windows.window(id).unwrap().tree;
            let action = tree.node(tree.find(["group", "action"]).unwrap()).unwrap();
            let [x, y, _, _] = expected;
            assert_eq!(action.rect, [x + 5, y + 13, x + 15, y + 24]);
            assert!(windows.show(id, true));
            windows.move_to(id, [3, 4]);
            assert!(windows.hide(id));
            assert!(windows.show(id, true));
            assert_eq!(
                windows.window(id).unwrap().rect(),
                if id == show { expected } else { [3, 4, 203, 104] }
            );
            windows.hide(id);
        }
    }
}

#[test] // LAY-041, NQP-046 (Q-1565): an open window is placed as if newly shown, by its full layout.
fn nqp_046_place_as_shown_recentres_an_open_window_by_its_full_layout() {
    let registry = registry::read(
        br#"
[show]
layout = 'ui/panel.cslayout'
place = 'centre_on_show'
[centre]
layout = 'ui/panel.cslayout'
place = 'centre'
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [401, 301], UiScale::default()).unwrap();
    windows.insert_layout("ui/panel.cslayout".into(), panel([12, 18, 212, 118]));
    let show = windows.create("show", 0).unwrap();
    let centre = windows.create("centre", 0).unwrap();
    for id in [show, centre] {
        assert!(windows.show(id, true));
        windows.move_to(id, [3, 4]);
        // A behaviour narrowed the live region; centring still uses the 200 × 100 layout root.
        windows.set_region(id, [3, 4, 53, 24]);
        windows.place_as_shown(id);
        let window = windows.window(id).unwrap();
        let [x, y, _, _] = window.rect();
        assert_eq!([x, y], if id == show { [100, 100] } else { [3, 4] });
        let tree = &window.tree;
        let action = tree.node(tree.find(["group", "action"]).unwrap()).unwrap();
        assert_eq!(action.rect[..2], [x + 5, y + 13]);
    }
}

#[test] // HLP-022 (LAY-041): the sub task bar is placed after loading and again on each viewport change,
// its bottom overlapping the task bar's top by the anchor's offset.
fn hlp_022_sub_task_bar_overlaps_the_task_bar_top_after_load_and_each_resize() {
    let registry = registry::read(
        br#"
[task_bar]
layout = 'ui/bar.cslayout'
place = { anchor = { edge = 'bottom' } }
[task_bar_sub]
layout = 'ui/sub.cslayout'
place = { anchor = { edge = 'top-right', offset = [-4, 6], after = 'task_bar' } }
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [1024, 768], UiScale::default()).unwrap();
    windows.insert_layout("ui/bar.cslayout".into(), panel([0, 0, 600, 40]));
    windows.insert_layout("ui/sub.cslayout".into(), panel([0, 0, 200, 100]));
    // Loaded before its anchor target; the registry still places it against the task bar.
    let sub = windows.create("task_bar_sub", 0).unwrap();
    let bar = windows.create("task_bar", 0).unwrap();
    for (viewport, s) in [
        ([1024, 768], 1),
        ([1920, 1080], 1),
        ([1280, 720], 2),
        ([1024, 768], 1),
    ] {
        windows.resize(viewport, UiScale::resolve(Some(f64::from(s)), 3.0));
        let [width, height] = viewport.map(|value| value as i32);
        let [bar_l, bar_t, bar_r, bar_b] = windows.window(bar).unwrap().rect();
        assert_eq!(
            [bar_l, bar_t, bar_r, bar_b],
            [
                (width - 600 * s) / 2,
                height - 40 * s,
                (width + 600 * s) / 2,
                height
            ]
        );
        let [l, t, r, b] = windows.window(sub).unwrap().rect();
        assert_eq!(
            b,
            bar_t + 6 * s,
            "bottom overlaps the task bar top at {viewport:?}"
        );
        assert_eq!(
            [l, r],
            [bar_r - 200 * s - 4 * s, bar_r - 4 * s],
            "at {viewport:?}"
        );
        assert_eq!(b - t, 100 * s);
    }
}

#[test] // T-LAY-03: all anchor edges and corners, including automatic scale.
fn t_lay_03_anchors_align_each_edge() {
    use AnchorEdge::{Bottom, BottomLeft, BottomRight, Left, Right, Top, TopLeft, TopRight};

    for (edge, horizontal, vertical) in [
        (TopLeft, 0, 0),
        (Top, 1, 0),
        (TopRight, 2, 0),
        (Left, 0, 1),
        (Right, 2, 1),
        (BottomLeft, 0, 2),
        (Bottom, 1, 2),
        (BottomRight, 2, 2),
    ] {
        for [width, height] in [[1024, 768], [1920, 1080], [2560, 1440]] {
            for s in [1, 2] {
                let scale = UiScale::resolve(None, f64::from(s));
                let [w, h] = [200 * s, 100 * s];
                let root = [12 * s, 18 * s, 212 * s, 118 * s];
                let rule = Placement::Anchor(Anchor {
                    edge,
                    offset: [2, -4],
                    after: None,
                    to: None,
                });
                let x = horizontal * (width - w) / 2 + 2 * s;
                let y = vertical * (height - h) / 2 - 4 * s;
                assert_eq!(
                    place_root(&rule, root, [width as u32, height as u32], scale, None, false),
                    [x, y, x + w, y + h],
                    "{edge:?} at {width}×{height}, scale {s}",
                );
            }
        }
    }
    assert_eq!(UiScale::resolve(None, 1.25).rect([-2, -1, 1, 2]), [-3, -1, 1, 3]);
}

/// The tester supplies a validated, unpacked B5 package. Its rectangles remain in the
/// test output for T-GST-06 and REF-017.
#[test]
#[ignore = "requires CS_UI_PLACEMENT_PACKAGE pointing to a validated, unpacked layout package"]
fn packaged_registry_rectangles() {
    let root = PathBuf::from(std::env::var_os("CS_UI_PLACEMENT_PACKAGE").unwrap());
    let registry = registry::read(&fs::read(root.join(registry::ASSET_ID)).unwrap()).unwrap();
    let mut assets = BTreeSet::new();
    let mut nations = BTreeSet::from([0]);
    for window in registry.values() {
        match &window.layout {
            Some(WindowLayout::ByNation(by_nation)) => {
                for (nation, asset) in by_nation {
                    nations.insert(nation.parse::<u32>().unwrap());
                    assets.insert(asset);
                }
            }
            Some(WindowLayout::Shared(asset)) => {
                assets.insert(asset);
            }
            None => {}
        }
        if let Placement::ByWidth(variants) = &window.place {
            assets.extend(variants.iter().map(|variant| &variant.layout));
        }
    }
    let names: Vec<_> = registry.keys().cloned().collect();
    let layouts: Vec<_> = assets
        .into_iter()
        .map(|asset| {
            let path = root.join(asset);
            let layout = layout::read(&fs::read(path).unwrap()).unwrap();
            (asset.clone(), layout)
        })
        .collect();
    let scale = UiScale::default();
    let mut windows = WindowManager::new(registry, [1024, 768], scale).unwrap();
    for (asset, layout) in layouts {
        windows.insert_layout(asset, layout);
    }
    println!("viewport,nation,window,left,top,right,bottom");
    for viewport in [[1024, 768], [1920, 1080]] {
        windows.resize(viewport, scale);
        let [width, height] = viewport;
        for nation in &nations {
            for name in &names {
                let [l, t, r, b] = windows.placement_for(name, *nation, false);
                let escaped = name.replace('"', "\"\"");
                println!("{width}x{height},{nation},\"{escaped}\",{l},{t},{r},{b}");
            }
        }
    }
}

fn bill(root: Rect) -> Layout {
    let [l, t, r, b] = root;
    layout::read(
        format!(
            r#"
format = 1
design_size = [1024, 768]
[root]
kind = "window"
rect = [{l}, {t}, {r}, {b}]
[[root.children]]
kind = "window"
id = "area"
rect = [20, 30, 31, 37]
"#
        )
        .as_bytes(),
    )
    .unwrap()
}

#[test] // LAY-041 (Q-2205): centring by halves on load, on resize, on show and when placed as shown.
fn lay_041_q2205_centre_halves_moves_odd_sizes_on_an_even_viewport() {
    let registry = registry::read(
        br#"
[bill]
layout = 'ui/bill.cslayout'
place = 'centre_on_show'
centre_halves = true
[bill_plain]
layout = 'ui/bill.cslayout'
place = 'centre_on_show'
[even]
layout = 'ui/even.cslayout'
place = 'centre'
centre_halves = true
[even_plain]
layout = 'ui/even.cslayout'
place = 'centre'
[offset]
layout = 'ui/bill.cslayout'
place = { centre_on_show = { offset = [5, -3] } }
centre_halves = true
[offset_plain]
layout = 'ui/bill.cslayout'
place = { centre_on_show = { offset = [5, -3] } }
[area]
layout = 'ui/bill.cslayout'
place = 'centre'
centre_on = 'area'
centre_halves = true
[area_plain]
layout = 'ui/bill.cslayout'
place = 'centre'
centre_on = 'area'
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [1023, 767], UiScale::default()).unwrap();
    // 313 × 130, as the reset bill; 370 × 131: an even width and an odd height.
    windows.insert_layout("ui/bill.cslayout".into(), bill([-2, -1, 311, 129]));
    windows.insert_layout("ui/even.cslayout".into(), bill([0, 0, 370, 131]));
    let origin = |windows: &WindowManager, id| {
        let [x, y, _, _] = windows.window(id).unwrap().rect();
        [x, y]
    };
    // 1024 ÷ 2 − 313 ÷ 2 = 356 against (1024 − 313) ÷ 2 = 355; 130 is even, so y is 319 either way.
    // The area is 11 × 7: 512 − 5 = 507 against 1013 ÷ 2 = 506, and 384 − 3 = 381 against 761 ÷ 2 = 380.
    let expected = [
        ("bill", [356, 319]),
        ("bill_plain", [355, 319]),
        ("even", [327, 319]),
        ("even_plain", [327, 318]),
        ("offset", [361, 316]),
        ("offset_plain", [360, 316]),
        ("area", [507, 381]),
        ("area_plain", [506, 380]),
    ];
    let ids = expected.map(|(name, _)| windows.create(name, 0).unwrap());
    // Placed again on a viewport change, from an odd viewport where both rules agree.
    windows.resize([1024, 768], UiScale::default());
    for (&id, (name, at)) in ids.iter().zip(expected) {
        assert_eq!(origin(&windows, id), at, "{name} after resize");
        let tree = &windows.window(id).unwrap().tree;
        let area = tree.node(tree.find(["area"]).unwrap()).unwrap();
        let [x, y] = at;
        assert_eq!(
            area.rect[..2],
            [x + 20, y + 30],
            "{name}: the window moves as a whole"
        );
    }
    for (&id, (name, at)) in ids.iter().zip(expected) {
        let on_show = name.starts_with("bill") || name.starts_with("offset");
        assert!(windows.show(id, true));
        windows.move_to(id, [3, 4]);
        assert!(windows.hide(id));
        assert!(windows.show(id, true));
        assert_eq!(
            origin(&windows, id),
            if on_show { at } else { [3, 4] },
            "{name} on show"
        );
        windows.move_to(id, [3, 4]);
        windows.place_as_shown(id);
        assert_eq!(
            origin(&windows, id),
            if on_show { at } else { [3, 4] },
            "{name} as shown"
        );
        windows.hide(id);
    }

    // The two rules part only for an odd size on an even viewport.
    let place = |viewport, root, halves| {
        let [x, y, _, _] = place_root(
            &Placement::Centre { offset: [0, 0] },
            root,
            viewport,
            UiScale::default(),
            None,
            halves,
        );
        [x, y]
    };
    let root = [-2, -1, 311, 128];
    assert_eq!(place([1024, 768], root, true), [356, 320]);
    assert_eq!(place([1024, 768], root, false), [355, 319]);
    assert_eq!(place([1023, 767], root, true), [355, 319]);
    assert_eq!(place([1023, 767], root, false), [355, 319]);
    // Wider than the viewport, each quotient still rounds toward zero.
    assert_eq!(place([100, 50], root, true), [-106, -39]);
    assert_eq!(place([100, 50], root, false), [-106, -39]);
}

#[test] // LAY-040 (Q-2400): `to` places a window against a control of its `after` window: computed from the layout
// before that window exists, then the live control after each resize and after a rule moves it; a control the
// layout lacks falls back to the window's rectangle.
fn lay_040_q2400_an_anchor_to_a_control_follows_that_control() {
    let registry = registry::read(
        br#"
[task_bar]
layout = 'ui/bar.cslayout'
place = { anchor = { edge = 'bottom' } }
[chat]
layout = 'ui/chat.cslayout'
place = { anchor = { edge = 'top-left', after = 'task_bar', to = 'group', offset = [0, -2] } }
[info]
layout = 'ui/chat.cslayout'
place = { anchor = { edge = 'top-left', after = 'task_bar', to = 'group/missing' } }
"#,
    )
    .unwrap();
    let mut windows = WindowManager::new(registry, [1024, 768], UiScale::default()).unwrap();
    windows.insert_layout("ui/bar.cslayout".into(), panel([0, 0, 600, 40]));
    windows.insert_layout("ui/chat.cslayout".into(), panel([0, 0, 200, 100]));
    // Created before the task bar: placed against the control as the bar's layout puts it.
    let chat = windows.create("chat", 0).unwrap();
    let [width, height] = [1024, 768];
    let bar_left = (width - 600) / 2;
    let group = [bar_left + 7, height - 40 + 9];
    assert_eq!(
        windows.window(chat).unwrap().rect(),
        [group[0], group[1] - 100 - 2, group[0] + 200, group[1] - 2]
    );
    let bar = windows.create("task_bar", 0).unwrap();
    let info = windows.create("info", 0).unwrap();
    for (viewport, s) in [([1920, 1080], 1), ([1280, 720], 2), ([1024, 768], 1)] {
        windows.resize(viewport, UiScale::resolve(Some(f64::from(s)), 3.0));
        let [bar_l, bar_t, _, _] = windows.window(bar).unwrap().rect();
        let [gl, gt] = [bar_l + 7 * s, bar_t + 9 * s];
        assert_eq!(
            windows.window(chat).unwrap().rect(),
            [gl, gt - 100 * s - 2 * s, gl + 200 * s, gt - 2 * s],
            "at {viewport:?}"
        );
        // The missing control falls back to the task bar's own rectangle.
        assert_eq!(
            windows.window(info).unwrap().rect(),
            [bar_l, bar_t - 100 * s, bar_l + 200 * s, bar_t],
            "at {viewport:?}"
        );
    }
    // A rule moves the control in the live bar; following the anchor puts the window against its new place.
    let tree = &mut windows.window_mut(bar).unwrap().tree;
    let id = tree.find(["group"]).unwrap();
    tree.node_mut(id).unwrap().rect = [30, 700, 60, 720];
    assert_eq!(windows.anchored_to_controls_of(bar), [chat, info]);
    windows.follow_anchor(chat, bar);
    assert_eq!(windows.window(chat).unwrap().rect(), [30, 598, 230, 698]);
}
