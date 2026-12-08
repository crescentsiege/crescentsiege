use cs_formats::layout::{
    self, WindowStyle,
    registry::{self, AnchorEdge, Placement, SlideEdge},
};

#[test] // LAY-040 and LAY-041.
fn reads_every_registry_form_and_applies_defaults() {
    let windows = registry::read(br#"
[empty]

[panel]
layout = "ui/panel.cslayout"
place = "file"
styles = ["always_on_top"]
save_position = true
template = true
slide = {from = "bottom", speed = 120, min_step = 0.5}

[login]
layout = {1 = "ui/login-a.cslayout", 2 = "ui/login-b.cslayout"}
place = "centre"

[title]
place = {centre = {offset = [-2, 3]}}

[popup]
place = {centre_on_show = {offset = [8, -10]}}
slide = {from = "top", speed = 120, speed_out = 200, min_step = 0}

[popup_default]
place = "centre_on_show"

[child]
place = {anchor = {edge = "top-left", after = "panel", offset = [0, 4]}}

[fullscreen]
place = "full_viewport"

[map]
place = {by_width = [{min_width = 1024, layout = "ui/map.cslayout"}, {min_width = 0, layout = "ui/base.cslayout"}]}
"#).unwrap();

    assert_eq!(windows["empty"].place, Placement::File);
    assert!(windows["empty"].layout.is_none());
    assert!(!windows["empty"].save_position && !windows["empty"].template);
    let panel = &windows["panel"];
    assert_eq!(
        panel.layout.as_ref().unwrap().for_nation(7),
        Some("ui/panel.cslayout")
    );
    assert_eq!(panel.place, Placement::File);
    assert_eq!(panel.styles, [WindowStyle::AlwaysOnTop]);
    assert!(panel.save_position && panel.template);
    assert_eq!(panel.slide.unwrap().from, SlideEdge::Bottom);
    assert_eq!(panel.slide.unwrap().out_speed(), 120.0);

    let login = &windows["login"];
    assert_eq!(
        login.layout.as_ref().unwrap().for_nation(2),
        Some("ui/login-b.cslayout")
    );
    assert_eq!(login.layout.as_ref().unwrap().for_nation(3), None);
    assert_eq!(login.place, Placement::Centre { offset: [0, 0] });
    assert_eq!(windows["title"].place, Placement::Centre { offset: [-2, 3] });
    assert_eq!(
        windows["popup"].place,
        Placement::CentreOnShow { offset: [8, -10] }
    );
    assert_eq!(windows["popup"].slide.unwrap().out_speed(), 200.0);
    assert_eq!(
        windows["popup_default"].place,
        Placement::CentreOnShow { offset: [0, 0] }
    );
    let Placement::Anchor(anchor) = &windows["child"].place else {
        panic!("expected anchor");
    };
    assert_eq!(anchor.edge, AnchorEdge::TopLeft);
    assert_eq!(anchor.offset, [0, 4]);
    assert_eq!(anchor.after.as_deref(), Some("panel"));
    assert_eq!(windows["fullscreen"].place, Placement::FullViewport);
    let Placement::ByWidth(variants) = &windows["map"].place else {
        panic!("expected width variants");
    };
    assert_eq!(variants[0].min_width, 1024);
    assert_eq!(variants[1].layout, "ui/base.cslayout");
}

#[test] // T-LAY-03 and T-GST-02: resolve the placement reference in every layout of the entry.
fn t_lay_03_pack_registry_resolves_centring_controls() {
    let registry = br#"
[panel]
layout = { 1 = 'ui/one.cslayout', 2 = 'ui/two.cslayout' }
place = 'centre'
centre_on = 'group/AREA'
"#;
    let root = r#"
format = 1
design_size = [1024, 768]
[root]
kind = 'window'
rect = [12, 18, 212, 118]
[[root.children]]
id = 'group'
kind = 'window'
rect = [7, 9, 57, 39]
"#;
    let children = "[[root.children.children]]\nkind = 'static'\nid = 'area'\nrect = [3, 2, 24, 12]";
    let available = |id: &str| {
        let data = if id == "ui/one.cslayout" {
            format!("{root}{children}")
        } else {
            root.to_owned()
        };
        layout::read(data.as_bytes()).map_err(|error| error.to_string())
    };
    let error = registry::read_with_layouts(registry, available)
        .unwrap_err()
        .to_string();
    assert!(error.contains("centre_on: control \"group/AREA\" not found in \"ui/two.cslayout\""));
    let windows = registry::read_with_layouts(registry, |id| {
        layout::read(format!("{root}{children}").as_bytes()).map_err(|error| format!("{id}: {error}"))
    })
    .unwrap();
    assert_eq!(windows["panel"].centre_on.as_deref(), Some("group/AREA"));
}

#[test] // LAY-040 and LAY-041.
fn rejects_invalid_entries_variants_and_anchor_chains() {
    for invalid in [
        "[panel]\nunknown = true",
        "[panel]\nlayout = '/abs'",
        "[panel]\nlayout = {another = 'ui/a.cslayout'}",
        "[panel]\nlayout = {01 = 'ui/a.cslayout'}",
        "[panel]\nplace = 'mystery'",
        "[panel]\nplace = {centre = {offset = [0]}}",
        "[panel]\nplace = {centre = {offset = [0, 1], mystery = true}}",
        "[panel]\nplace = {centre = {}, centre_on_show = {}}",
        "[panel]\nplace = {anchor = {edge = 'centre'}}",
        "[panel]\nplace = {anchor = {edge = 'left', after = 'missing'}}",
        "[panel]\nplace = {anchor = {edge = 'left', after = 'panel'}}",
        "[panel]\nplace = {anchor = {edge = 'left', after = 'side'}}\n[side]\nplace = {anchor = {edge = 'right', after = 'panel'}}",
        "[panel]\nplace = {by_width = []}",
        "[panel]\nplace = {by_width = [{min_width = 1, layout = '../path'}]}",
        "[panel]\nplace = {by_width = [{min_width = 1, layout = 'a'}, {min_width = 1, layout = 'b'}]}",
        "[panel]\nslide = {from = 'left', speed = 20, speed_out = -1, min_step = 0}",
        "[panel]\nslide = {from = 'left', speed = inf, min_step = 0}",
        "[panel]\nslide = {from = 'left', speed = 20, min_step = -1}",
    ] {
        assert!(registry::read(invalid.as_bytes()).is_err(), "{invalid}");
    }
}
