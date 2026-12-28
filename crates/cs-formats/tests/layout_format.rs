use std::fmt::Write as _;

use cs_formats::{
    layout::{self, ButtonMode, NodeKind, Residency, TextValue, WindowStyle},
    strings::StringId,
};

const HEADER: &str = "format = 1\ndesign_size = [1024, 768]\n";
const BASIC: &str = "kind = 'window'\nrect = [0, 0, 30, 20]\n";

#[test]
fn t_lay_010_escape_styles_parse_in_layout_and_registry() {
    let source = format!("{HEADER}[root]\n{BASIC}styles = ['passes_escape', 'ignores_escape']\n");
    let parsed = layout::read(source.as_bytes()).unwrap();
    assert!(matches!(
        parsed.root.kind,
        NodeKind::Window { styles } if styles == [WindowStyle::PassesEscape, WindowStyle::IgnoresEscape]
    ));
    let registry =
        layout::registry::read(b"[panel]\nstyles = ['ignores_escape', 'passes_escape']\n").unwrap();
    assert_eq!(
        registry["panel"].styles,
        [WindowStyle::IgnoresEscape, WindowStyle::PassesEscape]
    );
}

#[test]
fn t_lay_01_layout_kinds_and_round_trip() {
    let source = format!(
        "{HEADER}[root]\n{BASIC}{}",
        r#"
id = "Panel"
styles = ["always_on_top", "never_focus", "hides_others", "keep_on_hide_all", "hide_on_move", "dock_left", "dock_right", "exclusive_mouse"]
resident = "linger"
drag = [-5, 0, 30, 5]
sounds = { open = "audio/open.opus", hover = "audio/hover.opus" }

[[root.children]]
kind = "image"
rect = [10, 20, 40, 50]
texture = "ui/atlas.ktx2"
uv = [120, -1, -128.5, 256]
animated = true
fps = 30

[[root.children.children]]
kind = "image"
rect = [0, 0, 5, 5]

[[root.children]]
kind = "button"
rect = [1, 2, 3, 4]
mode = "toggle"
role = 4294967295
tooltip = "ui.panel.tooltip"

[[root.children]]
kind = "static"
rect = [0, 0, 3, 4]

[[root.children]]
kind = "area"
area_kind = 65535
rect = [0, 0, 3, 4]

[[root.children]]
kind = "area"
area_kind = "example"
rect = [0, 0, 3, 4]

[[root.children]]
kind = "text"
font = { role = "title", size = 14.5, bold = true, italic = true }
colour = 0xAABBCCDD
text = { literal = "안녕\n世界" }
line_spacing = -2
single_line = true
align = "right"
valign = "middle"
shadow = true
rect = [0, 0, 3, 4]

[[root.children]]
kind = "entry"
font = { role = "ui", size = 10 }
text = "ui.panel.initial"
password = true
digits = true
multi_line = true
auto_scroll = true
replace_on_first_key = true
max_bytes = 16
rect = [0, 0, 3, 4]

[[root.children]]
kind = "list"
font = { role = "body", size = 20 }
row_colour = 0xFF111111
rect = [0, 0, 3, 4]

[[root.children]]
kind = "progress"
direction = "down"
rect = [0, 0, 3, 4]

[[root.children]]
kind = "slider"
vertical = true
rect = [0, 0, 3, 4]

[[root.children]]
kind = "scrollbar"
rect = [0, 0, 3, 4]

[[root.children]]
kind = "tree"
rect = [0, 0, 3, 4]

[[root.children.children]]
kind = "tree_node"
rect = [0, 0, 3, 4]

[[root.children]]
kind = "tooltip"
rect = [0, 0, 3, 4]
"#
    );
    let parsed = layout::read(source.as_bytes()).unwrap();
    assert_eq!(parsed.design_size, [1024, 768]);
    assert_eq!(parsed.root.resident, Residency::Linger);
    assert_eq!(parsed.root.drag, Some([-5, 0, 30, 5]));
    assert!(matches!(
        &parsed.root.kind,
        NodeKind::Window { styles } if styles.len() == 8 && styles.contains(&WindowStyle::ExclusiveMouse)
    ));
    let children = &parsed.root.children;
    assert_eq!(children.len(), 13);
    let NodeKind::Image {
        texture,
        uv,
        animated,
        fps,
    } = &children[0].kind
    else {
        panic!("expected image");
    };
    assert_eq!(texture.as_deref(), Some("ui/atlas.ktx2"));
    assert_eq!(*uv, [120.0, -1.0, -128.5, 256.0]);
    assert!(*animated);
    assert_eq!(*fps, 30.0);
    assert_eq!(children[0].rect, [10, 20, 40, 50]);
    assert!(matches!(
        children[0].children[0].kind,
        NodeKind::Image { texture: None, .. }
    ));

    assert_eq!(
        children[1].kind,
        NodeKind::Button {
            mode: ButtonMode::Toggle,
            hit: None
        }
    );
    assert_eq!(children[1].button_hit_rect(), Some([1, 2, 3, 4]));
    assert_eq!(children[1].role, u32::MAX);
    assert_eq!(
        children[1].tooltip,
        Some(TextValue::Id(StringId("ui.panel.tooltip".into())))
    );
    let NodeKind::Text(text) = &children[5].kind else {
        panic!("expected text");
    };
    assert_eq!(text.text, Some(TextValue::Literal("안녕\n世界".into())));
    assert_eq!(text.colour, 0xAABBCCDD);
    let NodeKind::Entry(entry) = &children[6].kind else {
        panic!("expected entry");
    };
    assert!(
        entry.password && entry.digits && entry.multi_line && entry.auto_scroll && entry.replace_on_first_key
    );
    assert_eq!(entry.max_bytes, 16);
    assert_eq!(
        entry.text.text,
        Some(TextValue::Id(StringId("ui.panel.initial".into())))
    );
    assert!(matches!(children[11].children[0].kind, NodeKind::TreeNode));

    let written = layout::write(&parsed).unwrap();
    assert_eq!(layout::read(written.as_bytes()).unwrap(), parsed);
    assert_eq!(layout::write(&parsed).unwrap(), written);
}

#[test]
fn t_lay_01_rejects_malformed_layouts() {
    for node in [
        "kind = 'unknown'\nrect = [0,0,0,0]",
        "kind = 'window'",
        "kind = 'window'\nrect = [0,0,0]",
        "kind = 'window'\nrect = [16385,0,16385,0]",
        "kind = 'window'\nrect = [0,1,0,0]",
        "kind = 'window'\nrect = [0,0,0,0]\ndrag = [-16385,0,0,0]",
        "kind = 'window'\nrect = [0,0,0,0]\nstyles = ['unrecognised']",
        "kind = 'static'\nrect = [0,0,0,0]\nmode = 'push'",
        "kind = 'button'\nrect = [0,0,0,0]\nhit = [2,0,1,0]",
        "kind = 'button'\nrect = [0,0,0,0]\nmode = 'other'",
        "kind = 'window'\nrect = [0,0,0,0]\nrole = -1",
        "kind = 'window'\nrect = [0,0,0,0]\nsounds.click = '../no.opus'",
        "kind = 'window'\nrect = [0,0,0,0]\nsounds.unknown = 'foo.opus'",
        "kind = 'window'\nrect = [0,0,0,0]\ntooltip = 'Unmarked literal'",
        "kind = 'window'\nrect = [0,0,0,0]\ntooltip = {literal = 'foo', unknown = 1}",
        "kind = 'image'\nrect = [0,0,0,0]\nuv = [0,inf,0,0]",
        "kind = 'image'\nrect = [0,0,0,0]\nfps = nan",
        "kind = 'image'\nrect = [0,0,0,0]\ntexture = '/absolute.ktx2'",
        "kind = 'text'\nrect = [0,0,0,0]",
        "kind = 'entry'\nrect = [0,0,0,0]\nfont = {role = 'ui', size = 10}\nunknown = true",
        "kind = 'text'\nrect = [0,0,0,0]\nfont = {role = 'ui', size = 10}\npassword = true",
        "kind = 'text'\nrect = [0,0,0,0]\nfont = {role = 'ui', size = 0}",
    ] {
        assert!(
            layout::read(format!("{HEADER}[root]\n{node}").as_bytes()).is_err(),
            "{node}"
        );
    }
    assert!(layout::validate(b"\xff").is_err());
    assert!(layout::validate(format!("{HEADER}[root]\n{BASIC}rect = [0,0,0,0]").as_bytes()).is_err());
    for header in [
        "format = 2\ndesign_size = [10, 10]\n",
        "format = 1\ndesign_size = [0, 10]\n",
        "format = 1\ndesign_size = [10, 10]\nunknown = true\n",
    ] {
        assert!(layout::validate(format!("{header}[root]\n{BASIC}").as_bytes()).is_err());
    }
}

#[test]
fn t_lay_01_enforces_node_count_and_depth_on_read_and_write() {
    let mut wide = format!("{HEADER}[root]\n{BASIC}");
    for _ in 1..layout::MAX_NODES {
        writeln!(wide, "[[root.children]]\n{BASIC}").unwrap();
    }
    let mut layout = layout::read(wide.as_bytes()).unwrap();
    assert_eq!(layout.root.children.len(), 4095);
    assert!(layout::write(&layout).is_ok());
    layout.root.children.push(layout.root.children[0].clone());
    assert!(
        layout::write(&layout)
            .unwrap_err()
            .to_string()
            .contains("4096 nodes")
    );
    writeln!(wide, "[[root.children]]\n{BASIC}").unwrap();
    assert!(
        layout::read(wide.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("4096 nodes")
    );

    let mut deep = format!("{HEADER}[root]\n{BASIC}");
    for depth in 1..layout::MAX_DEPTH {
        writeln!(deep, "[[root{}]]\n{BASIC}", ".children".repeat(depth)).unwrap();
    }
    let mut layout = layout::read(deep.as_bytes()).unwrap();
    let written = layout::write(&layout).unwrap();
    assert_eq!(layout::read(written.as_bytes()).unwrap(), layout);
    let leaf = layout.root.children[0].clone();
    let mut branch = &mut layout.root;
    for _ in 1..layout::MAX_DEPTH {
        branch = branch.children.first_mut().unwrap();
    }
    branch.children.push(leaf);
    assert!(
        layout::write(&layout)
            .unwrap_err()
            .to_string()
            .contains("depth 16")
    );
    writeln!(deep, "[[root{}]]\n{BASIC}", ".children".repeat(layout::MAX_DEPTH)).unwrap();
    assert!(
        layout::read(deep.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("depth 16")
    );
}

#[test]
fn t_lay_02_lookup_is_case_insensitive_and_prefers_later_direct_children() {
    let source = format!(
        "{HEADER}[root]\n{BASIC}{}",
        r#"
[[root.children]]
kind = "button"
id = "Confirm"
rect = [0, 0, 0, 0]
role = 1

[[root.children]]
kind = "button"
id = "confirm"
rect = [0, 0, 0, 0]
role = 2

[[root.children.children]]
kind = "static"
id = "Étiquette"
rect = [0, 0, 0, 0]
"#
    );
    let layout = layout::read(source.as_bytes()).unwrap();
    assert_eq!(layout.root.find_child("coNFiRM").unwrap().role, 2);
    assert!(layout.root.find_child("Étiquette").is_none());
    assert_eq!(
        layout.root.find_path(["CONFIRM", "étiquette"]).unwrap().id,
        "Étiquette"
    );
    assert!(layout.root.find_path(["missing", "confirm"]).is_none());
}

// UIS-036 (Q-2514), LAY §2: a progress control's optional trail image, role 2, reads, validates and round-trips with
// the background and fill; a role that is not a u32 is still refused, under a progress control as anywhere.
#[test]
fn uis_036_q2514_progress_takes_a_role_2_trail_image() {
    let image = |role: &str| {
        format!(
            "[[root.children.children]]\nkind = 'image'\nrect = [0, 0, 30, 4]\nrole = {role}\ntexture = 'ui/bar.ktx2'\n"
        )
    };
    let progress = "[[root.children]]\nkind = 'progress'\nid = 'bar'\nrect = [0, 0, 30, 4]\n";
    let source = format!(
        "{HEADER}[root]\n{BASIC}{progress}{}{}{}",
        image("0"),
        image("1"),
        image("2")
    );
    layout::validate(source.as_bytes()).unwrap();
    let parsed = layout::read(source.as_bytes()).unwrap();
    let bar = parsed.root.find_child("bar").unwrap();
    assert!(matches!(bar.kind, NodeKind::Progress { .. }));
    assert_eq!(
        bar.children.iter().map(|child| child.role).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let written = layout::write(&parsed).unwrap();
    assert_eq!(layout::read(written.as_bytes()).unwrap(), parsed);

    for role in ["-1", "'trail'", "2.5"] {
        let source = format!("{HEADER}[root]\n{BASIC}{progress}{}{}", image("0"), image(role));
        assert!(layout::validate(source.as_bytes()).is_err(), "{role}");
    }
}
