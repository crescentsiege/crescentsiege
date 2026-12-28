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

#[test] // LAY-040 (Q-2196): `form` is "current" by default or "older"; nothing else reads.
fn lay_040_q2196_form_defaults_to_current_and_takes_older() {
    let windows = registry::read(
        br#"
[select]
layout = {1 = "ui/select-a.cslayout", 2 = "ui/select-b.cslayout"}
form = "older"

[create]
form = "current"

[login]
"#,
    )
    .unwrap();
    assert_eq!(windows["select"].form, registry::WindowForm::Older);
    assert_eq!(windows["create"].form, registry::WindowForm::Current);
    assert_eq!(windows["login"].form, registry::WindowForm::Current);

    for bad in [
        r#"form = "Older""#,
        r#"form = "old""#,
        "form = true",
        r#"form = """#,
    ] {
        let text = format!("[select]\n{bad}\n");
        assert!(registry::read(text.as_bytes()).is_err(), "{bad}");
    }
}

#[test] // LAY-040 (Q-2471): `close_button` is an optional control path, none by default.
fn lay_040_q2471_close_button_is_an_optional_control_path() {
    let windows = registry::read(
        br#"
[warps]
layout = "ui/warps.cslayout"
close_button = "base/btn_x"

[plain]
layout = "ui/plain.cslayout"
"#,
    )
    .unwrap();
    assert_eq!(windows["warps"].close_button.as_deref(), Some("base/btn_x"));
    assert_eq!(windows["plain"].close_button, None);
    for bad in [
        "close_button = true",
        "close_button = 1",
        "close_button = ['btn_x']",
    ] {
        let text = format!("[warps]\n{bad}\n");
        assert!(registry::read(text.as_bytes()).is_err(), "{bad}");
    }
}

#[test] // LAY-041 (Q-2205): `centre_halves` defaults to false and needs centre or centre_on_show placement.
fn lay_041_q2205_centre_halves_needs_centring_and_defaults_to_false() {
    let windows = registry::read(
        br#"
[bill]
layout = "ui/bill.cslayout"
place = "centre_on_show"
centre_halves = true

[centred]
layout = "ui/bill.cslayout"
place = { centre = { offset = [4, -2] } }
centre_on = "group/area"
centre_halves = true

[unset]
place = "centre"

[off]
place = "centre_on_show"
centre_halves = false
"#,
    )
    .unwrap();
    assert!(windows["bill"].centre_halves);
    assert_eq!(windows["bill"].place, Placement::CentreOnShow { offset: [0, 0] });
    assert!(windows["centred"].centre_halves);
    assert_eq!(windows["centred"].place, Placement::Centre { offset: [4, -2] });
    assert!(!windows["unset"].centre_halves);
    assert!(!windows["off"].centre_halves);

    for place in [
        "",
        "place = 'file'",
        "place = {anchor = {edge = 'top'}}",
        "place = 'full_viewport'",
        "place = {scaled = {}}",
        "place = {by_width = [{min_width = 1, layout = 'ui/wide.cslayout'}]}",
    ] {
        let text = format!("[bill]\n{place}\ncentre_halves = true\n");
        let error = registry::read(text.as_bytes()).unwrap_err().to_string();
        assert_eq!(
            error, "window \"bill\": centre_halves requires centre or centre_on_show placement",
            "{place:?}",
        );
        // Off, the flag is accepted with any rule.
        let text = format!("[bill]\n{place}\ncentre_halves = false\n");
        assert!(registry::read(text.as_bytes()).is_ok(), "{place:?}");
    }
    assert!(registry::read(b"[bill]\nplace = 'centre'\ncentre_halves = 1\n").is_err());
}

#[test] // LAY-040 (Q-2400): `to` beside `after` reads a control path, none by default; without `after`, or a bad path, is refused.
fn lay_040_q2400_anchor_to_names_a_control_of_the_after_window() {
    let windows = registry::read(
        br#"
[bar]
place = {anchor = {edge = "bottom-left"}}

[chat]
place = {anchor = {edge = "top-left", after = "bar", to = "base_menu/frame", offset = [0, -2]}}

[info]
place = {anchor = {edge = "top-right", after = "bar"}}
"#,
    )
    .unwrap();
    let Placement::Anchor(anchor) = &windows["chat"].place else {
        panic!("expected anchor");
    };
    assert_eq!(anchor.to.as_deref(), Some("base_menu/frame"));
    assert_eq!(anchor.after.as_deref(), Some("bar"));
    let Placement::Anchor(anchor) = &windows["info"].place else {
        panic!("expected anchor");
    };
    assert_eq!(anchor.to, None);

    for bad in [
        "place = {anchor = {edge = 'top', to = 'base_menu'}}",
        "place = {anchor = {edge = 'top', after = 'bar', to = ''}}",
        "place = {anchor = {edge = 'top', after = 'bar', to = 'base_menu//frame'}}",
        "place = {anchor = {edge = 'top', after = 'bar', to = 3}}",
    ] {
        let text = format!("[bar]\n[chat]\n{bad}\n");
        assert!(registry::read(text.as_bytes()).is_err(), "{bad}");
    }
}
