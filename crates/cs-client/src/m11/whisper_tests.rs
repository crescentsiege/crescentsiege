use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

use super::*;
use crate::front::social_test::{DEFAULT_HUD, Fixture};

fn fixture(config: &str, hud: &str) -> Fixture {
    fixture_with(config, hud, "")
}

const OPEN_PATHS: &[&str] = &[
    "btn_bar",
    "btn_close",
    "btn_hide",
    "scroll",
    "btn_chat",
    "exit_id",
    "edit_chat",
    "exit_chat",
];
const FOLDED_PATHS: &[&str] = &["btn_bar", "exit_id", "btn_open"];

/// As [fixture], with extra HUD strings appended to the fixture's string table.
fn fixture_with(config: &str, hud: &str, strings: &str) -> Fixture {
    Fixture::new(
        config,
        &[
            (OPEN, OPEN_PATHS),
            (FOLDED, FOLDED_PATHS),
            ("name_change", &["text_explanation"]),
        ],
        |source| {
            source.insert("profile/hud.toml", format!("{DEFAULT_HUD}\n{hud}"));
            if !strings.is_empty() {
                source.insert(
                    "strings/en/hud.toml",
                    format!("\"hud.chat.line\"='{{name}}: {{text}}'\n{strings}"),
                );
            }
        },
    )
}

fn pair(f: &Fixture, index: usize) -> &Pair {
    &f.front.social.whispers.pairs[index]
}

fn node<'a>(f: &'a Fixture, id: WindowId, path: &str) -> &'a cs_ui::tree::UiNode {
    let tree = &f.front.ui.windows.window(id).unwrap().tree;
    tree.node(tree.find(path.split('/')).unwrap()).unwrap()
}

fn visible(f: &Fixture, id: WindowId) -> bool {
    f.front.ui.windows.window(id).unwrap().visible()
}

fn incoming(f: &mut Fixture, from: &str, text: &str) {
    f.chat(p::ChatChannel::Whisper, from, text, false);
}

fn click(f: &mut Fixture, id: WindowId, control: &str) {
    let node = f.front.whisper_node(id, control).unwrap();
    f.front.whisper_input(
        &UiFrame {
            events: vec![UiEvent::Click { node }],
            ..Default::default()
        },
        None,
    );
}

#[test]
fn t_csc_120_choosing_partner_opens_locally_without_sending() {
    let mut f = fixture("", "");
    f.front.choose_social_whisper("Mica");
    let pair = pair(&f, 0);
    assert_eq!(pair.name, "Mica");
    assert!(visible(&f, pair.open));
    assert!(!visible(&f, pair.bar));
    assert!(f.requests().is_empty());
}

#[test]
fn t_csc_121_pair_limit_preserves_expanded_and_evicts_oldest_folded() {
    let mut f = fixture("", "whisper.max=2\nwhisper.x=25\nwhisper.above_bottom=300");
    f.front.choose_social_whisper("Mica");
    let open = pair(&f, 0).open;
    f.front.choose_social_whisper("MICA");
    assert_eq!(f.front.social.whispers.pairs.len(), 1);
    let [x, top, ..] = f.front.ui.windows.window(open).unwrap().rect();
    assert_eq!([x, top], [25, 180]);
    incoming(&mut f, "Elm", "First");
    let old_bar = pair(&f, 1).bar;
    assert!(visible(&f, old_bar));
    assert!(!visible(&f, pair(&f, 1).open));
    incoming(&mut f, "Briar", "Second");
    assert!(f.front.ui.windows.window(old_bar).is_none());
    f.front.choose_social_whisper("BRIAR");
    incoming(&mut f, "Ash", "Fallback line");
    assert_eq!(f.front.social.whispers.pairs.len(), 2);
    assert_eq!(pair(&f, 0).open, open);
    assert!(
        f.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text.contains("Fallback line"))
    );
}

#[test]
fn t_csc_122_lines_retain_configured_history_and_use_friend_colour() {
    let mut f = fixture("whisper.lines=2\nwhisper.display_lines=1", "");
    f.reply(Reply::FriendList(p::FriendList {
        friends: vec![p::FriendEntry {
            name: "Mica".into(),
            online: true,
            party: false,
        }],
    }));
    for text in ["First", "Second", "Third"] {
        incoming(&mut f, "mica", text);
    }
    let pair = pair(&f, 0);
    assert_eq!(pair.lines.len(), 2);
    assert!(pair.lines[0].0.contains("Second"));
    assert!(pair.lines[1].0.contains("Third"));
    assert_eq!(
        pair.lines[1].1,
        HudSettings::from_profile(&f.front.content.profile).whisper_friend_text
    );
    assert!(pair.flashing.is_some());
    let ControlState::Text(output) = &node(&f, pair.open, "exit_chat").control else {
        panic!("expected a text output");
    };
    let shown = output.rows.as_deref().unwrap();
    assert_eq!(shown.len(), 1);
    assert!(shown[0].0.contains("Third"));
}

#[test]
fn t_csc_123_partner_name_uses_full_and_folded_colours() {
    let mut f = fixture(
        "whisper.open_name_friend=false\nwhisper.open_name_colour=0xff112233",
        "",
    );
    f.reply(Reply::FriendList(p::FriendList {
        friends: vec![p::FriendEntry {
            name: "Mica".into(),
            online: true,
            party: false,
        }],
    }));
    incoming(&mut f, "Mica", "Hello");
    let pair = pair(&f, 0);
    for (id, expected) in [
        (pair.open, 0xff112233),
        (
            pair.bar,
            HudSettings::from_profile(&f.front.content.profile).whisper_friend_name,
        ),
    ] {
        let node = node(&f, id, "exit_id");
        assert_eq!(node.text.as_deref(), Some("Mica"));
        assert!(matches!(&node.kind, NodeKind::Text(text) if text.colour == expected));
    }
}

#[test]
fn t_csc_124_submit_routes_text_to_partner_and_toggles_empty_focus() {
    let mut f = fixture("whisper.own_colour=0xff334455", "chat.max_input=36");
    f.front.choose_social_whisper("Mica");
    let open = pair(&f, 0).open;
    let entry = f.front.whisper_node(open, "edit_chat").unwrap();
    let tree = &mut f.front.ui.windows.window_mut(open).unwrap().tree;
    assert!(matches!(&tree.node(entry).unwrap().kind, NodeKind::Entry(entry) if entry.max_bytes == 36));
    tree.node_mut(entry).unwrap().text = Some("Hello".into());
    click(&mut f, open, "btn_chat");
    assert_eq!(
        f.requests(),
        [Request::ChatSend(p::ChatSend {
            channel: p::ChatChannel::Whisper,
            to: Some("Mica".into()),
            text: "Hello".into()
        })]
    );
    assert!(node(&f, open, "edit_chat").text.is_none());
    assert_eq!(
        pair(&f, 0).lines.back().unwrap(),
        &("Hello".to_owned(), 0xff334455)
    );
    let focused = f.front.ui.windows.window(open).unwrap().tree.focused_entry();
    click(&mut f, open, "btn_chat");
    assert_ne!(
        f.front.ui.windows.window(open).unwrap().tree.focused_entry(),
        focused
    );
    assert!(f.requests().is_empty());
}

#[test]
fn t_csc_125_bar_flashes_on_period_boundaries_and_open_stops_flash() {
    let mut f = fixture("", "");
    incoming(&mut f, "Mica", "Hello");
    let (open, bar) = (pair(&f, 0).open, pair(&f, 0).bar);
    for (now, visual) in [
        (0.99, ButtonVisual::Pressed),
        (1.0, ButtonVisual::Disabled),
        (2.0, ButtonVisual::Pressed),
    ] {
        f.at(now);
        f.front.advance_whispers();
        assert_eq!(node(&f, bar, "btn_bar").button_visual, visual);
    }
    click(&mut f, bar, "btn_open");
    assert!(visible(&f, open));
    assert!(!visible(&f, bar));
    assert!(pair(&f, 0).flashing.is_none());
    f.front.whisper_input(&UiFrame::default(), Some(open));
    assert!(visible(&f, bar));
    assert_eq!(node(&f, bar, "btn_bar").button_visual, ButtonVisual::Normal);
    click(&mut f, bar, "btn_open");
    click(&mut f, open, "btn_close");
    assert!(f.front.social.whispers.pairs.is_empty());
}

#[test]
fn t_csc_126_folded_bars_stack_newest_first_and_wrap_to_next_column() {
    let mut f = fixture("", "whisper.max=5\nwhisper.x=12\nwhisper.above_bottom=125");
    for name in ["Mica", "Elm", "Ash", "Briar"] {
        incoming(&mut f, name, "Hello");
    }
    let rect = |index| f.front.ui.windows.window(pair(&f, index).bar).unwrap().rect();
    assert_eq!(rect(3), [12, 355, 172, 475]);
    assert_eq!(rect(2), [12, 235, 172, 355]);
    assert_eq!(rect(1), [12, 115, 172, 235]);
    assert_eq!(rect(0), [172, 355, 332, 475]);
}

/// The party request's bar and question (NQP-075).
const ASK_BAR: &str = "party_ask_bar";
const ASK: &str = "party_ask";
const ASK_STACK: &str = "whisper.max=5\nwhisper.x=12\nwhisper.above_bottom=125";

/// As [fixture], with the party request's bar and question as further windows.
fn ask_fixture(hud: &str) -> Fixture {
    Fixture::new(
        "",
        &[
            (OPEN, OPEN_PATHS),
            (FOLDED, FOLDED_PATHS),
            (ASK_BAR, &["txt_name", "btn_bar", "btn_open"]),
            (ASK, &["text_msg", "btn_ok", "btn_cancel"]),
        ],
        |source| {
            source.insert("profile/hud.toml", format!("{DEFAULT_HUD}\n{hud}"));
        },
    )
}

/// The player (character 1) leads a party, and `name` asks to join it from the party board (NQP-075).
fn party_request(f: &mut Fixture, name: &str) {
    f.reply(Reply::PartyInfo(p::PartyInfo {
        party: 8,
        leader: 1,
        loot: p::PartyLootMode::Taker,
        max_size: 8,
    }));
    f.reply(Reply::BoardJoinAsked(p::BoardJoinAsked {
        from: 74,
        name: name.into(),
        level: 6,
        class: 1,
    }));
}

fn rect(f: &Fixture, id: WindowId) -> [i32; 4] {
    f.front.ui.windows.window(id).unwrap().rect()
}

// CSC-126, NQP-075 (Q-2589): the party request's bar is one more bar of the folded stack. Shown after two folded
// whispers, it takes the bottom place, where the next bar would, and the whisper bars move up; a whisper folded
// after it is newer still and takes the bottom place in turn.
#[test]
fn t_csc_126_q2589_the_party_request_bar_stacks_as_the_newest_bar() {
    let mut f = ask_fixture(ASK_STACK);
    for name in ["Mica", "Elm"] {
        incoming(&mut f, name, "Hello");
    }
    let bar = f.window(ASK_BAR);
    party_request(&mut f, "Courier");
    assert!(visible(&f, bar));
    assert_eq!(rect(&f, bar), [12, 355, 172, 475], "the bottom place");
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 235, 172, 355]);
    assert_eq!(rect(&f, pair(&f, 0).bar), [12, 115, 172, 235]);
    f.front.advance_whispers();
    assert_eq!(rect(&f, bar), [12, 355, 172, 475], "the stack keeps its order");
    incoming(&mut f, "Ash", "Hello");
    assert_eq!(rect(&f, pair(&f, 2).bar), [12, 355, 172, 475]);
    assert_eq!(rect(&f, bar), [12, 235, 172, 355]);
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 115, 172, 235]);
    assert_eq!(rect(&f, pair(&f, 0).bar), [172, 355, 332, 475]);
}

// CSC-126, NQP-075 (Q-2589): the party request's bar leaves the stack when it hides (here, opened to its question),
// and the bars above it close up at once.
#[test]
fn t_csc_126_q2589_the_bars_close_up_when_the_party_request_bar_hides() {
    let mut f = ask_fixture(ASK_STACK);
    for name in ["Mica", "Elm"] {
        incoming(&mut f, name, "Hello");
    }
    party_request(&mut f, "Courier");
    let bar = f.window(ASK_BAR);
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 235, 172, 355]);
    let mut frame = f.click(ASK_BAR, "btn_open");
    f.front.nqp_input(&mut frame, None, false);
    assert!(!visible(&f, bar));
    assert!(visible(&f, f.window(ASK)));
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 355, 172, 475]);
    assert_eq!(rect(&f, pair(&f, 0).bar), [12, 235, 172, 355]);
    f.front.advance_whispers();
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 355, 172, 475]);
    assert_eq!(rect(&f, pair(&f, 0).bar), [12, 235, 172, 355]);
}

// CSC-126, NQP-075 (Q-2589): a party request's bar the player dragged keeps its place and leaves the stack; the
// whisper bars close up and later bars stack without it.
#[test]
fn t_csc_126_q2589_a_dragged_party_request_bar_keeps_its_place_and_leaves_the_stack() {
    let mut f = ask_fixture(ASK_STACK);
    for name in ["Mica", "Elm"] {
        incoming(&mut f, name, "Hello");
    }
    party_request(&mut f, "Courier");
    let bar = f.window(ASK_BAR);
    let [l, t, ..] = rect(&f, bar);
    assert_eq!([l, t], [12, 355]);
    // The fixture's bar is dragged by its background, below its controls.
    {
        let tree = &mut f.front.ui.windows.window_mut(bar).unwrap().tree;
        let root = tree.root().unwrap();
        let node = tree.node_mut(root).unwrap();
        node.drag = Some(node.rect);
    }
    let start = [l + 80, t + 80];
    for (point, left) in [
        (start, drawn::left(true, true, false)),
        ([start[0] + 30, start[1] - 40], drawn::left(false, true, false)),
        ([start[0] + 30, start[1] - 40], drawn::left(false, false, true)),
    ] {
        drawn::mouse(&mut f, point, left);
        if left.held {
            f.front.advance_whispers();
        }
    }
    let [x, y, ..] = rect(&f, bar);
    assert_eq!([x, y], [l + 30, t - 40]);
    assert!(
        f.front
            .social
            .whispers
            .ask
            .as_ref()
            .is_some_and(|ask| ask.dragged)
    );
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 355, 172, 475]);
    assert_eq!(rect(&f, pair(&f, 0).bar), [12, 235, 172, 355]);
    incoming(&mut f, "Ash", "Hello");
    f.front.advance_whispers();
    let [x, y, ..] = rect(&f, bar);
    assert_eq!([x, y], [l + 30, t - 40], "a dragged bar keeps its place");
    assert_eq!(rect(&f, pair(&f, 2).bar), [12, 355, 172, 475]);
    assert_eq!(rect(&f, pair(&f, 1).bar), [12, 235, 172, 355]);
}

// CSC-126, NQP-075 (Q-2589): with no folded whisper the party request's bar takes the stack's first place.
#[test]
fn t_csc_126_q2589_without_whispers_the_party_request_bar_takes_the_first_place() {
    let mut f = ask_fixture(ASK_STACK);
    let bar = f.window(ASK_BAR);
    party_request(&mut f, "Courier");
    assert!(visible(&f, bar));
    assert_eq!(rect(&f, bar), [12, 355, 172, 475]);
    f.front.advance_whispers();
    assert_eq!(rect(&f, bar), [12, 355, 172, 475]);
}

#[test]
fn t_csc_127_whispers_are_suppressed_and_zone_clear_is_configurable() {
    for clear in [true, false] {
        let mut f = fixture(
            &format!("whisper.clear_on_zone={clear}\nwhisper.boxes_take_keys=false"),
            "",
        );
        assert!(f.front.social_boxes_take_keys());
        f.front.choose_social_whisper("Mica");
        assert!(!f.front.social_boxes_take_keys());
        let (open, bar) = (pair(&f, 0).open, pair(&f, 0).bar);
        f.front.social_show("name_change").unwrap();
        f.front.advance_whispers();
        assert!(!visible(&f, open) && !visible(&f, bar));
        f.front.social_hide("name_change");
        f.front.advance_whispers();
        assert!(visible(&f, bar));
        f.reply(Reply::ZoneChange(p::ZoneChange {
            zone: 8,
            position: [0.0; 3],
            heading: 0.0,
        }));
        assert_eq!(f.front.social.whispers.is_empty(), clear);
        assert_eq!(f.front.social_boxes_take_keys(), clear);
    }
}

// Draw-order fixtures: a background image under a bar button with one image per state, the partner's name
// over the bar and the lines below it, in authored drawing order, with run-time copies reversing their
// children (UIS-028's `ui.copy_reverses_children`).
mod drawn {
    use std::{sync::Arc, time::Duration};

    use cs_formats::{
        font::roles,
        layout::{self, Layout, LayoutNode},
    };
    use cs_profile::MANIFEST_ID;
    use cs_ui::{
        CursorShape, ImePurpose, UiPlatform,
        controls::Controls,
        draw::{UiDrawList, UiTexture},
        input::{CursorPosition, MouseButtonState, UiInput},
        text::TextEngine,
    };

    use super::*;

    const BACK: &str = "ui/whisper_back.ktx2";
    const BAR: [&str; 4] = [
        "ui/bar_normal.ktx2",
        "ui/bar_pressed.ktx2",
        "ui/bar_hover.ktx2",
        "ui/bar_disabled.ktx2",
    ];

    fn node(id: &str, rect: layout::Rect, kind: NodeKind) -> LayoutNode {
        LayoutNode {
            id: id.into(),
            rect,
            kind,
            children: vec![],
            drag: None,
            role: 0,
            tooltip: None,
            sounds: Default::default(),
            resident: Default::default(),
            hidden: false,
        }
    }

    fn text(single_line: bool) -> layout::Text {
        layout::Text {
            font: layout::Font {
                role: "ui".into(),
                size: 12.0,
                bold: false,
                italic: false,
            },
            colour: u32::MAX,
            text: None,
            line_spacing: 0,
            single_line,
            align: Default::default(),
            valign: Default::default(),
            shadow: false,
        }
    }

    fn image(id: &str, rect: layout::Rect, texture: &str, role: u32) -> LayoutNode {
        LayoutNode {
            role,
            ..node(
                id,
                rect,
                NodeKind::Image {
                    texture: Some(texture.into()),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    animated: false,
                    fps: 0.0,
                },
            )
        }
    }

    fn button(id: &str, rect: layout::Rect) -> LayoutNode {
        node(
            id,
            rect,
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
        )
    }

    fn window(height: i32, controls: Vec<LayoutNode>) -> String {
        let bar = [0, 0, 160, 20];
        let mut root = node("root", [0, 0, 160, height], NodeKind::Window { styles: vec![] });
        root.children
            .push(image("img_back", [0, 0, 160, height], BACK, 0));
        let mut btn_bar = button("btn_bar", bar);
        for (role, texture) in BAR.iter().enumerate() {
            btn_bar
                .children
                .push(image(&format!("img_bar_{role}"), bar, texture, role as u32));
        }
        root.children.push(btn_bar);
        root.children
            .push(node("exit_id", [30, 2, 110, 18], NodeKind::Text(text(true))));
        root.children.extend(controls);
        layout::write(&Layout {
            format: layout::FORMAT_VERSION,
            design_size: [640, 480],
            root,
        })
        .unwrap()
    }

    pub(super) fn fixture(hud: &str) -> Fixture {
        let entry = layout::Entry {
            text: text(true),
            password: false,
            digits: false,
            multi_line: false,
            auto_scroll: true,
            replace_on_first_key: false,
            max_bytes: 48,
        };
        let open = window(
            110,
            vec![
                button("btn_hide", [120, 0, 140, 20]),
                button("btn_close", [140, 0, 160, 20]),
                node("exit_chat", [0, 24, 150, 80], NodeKind::Text(text(false))),
                node(
                    "scroll",
                    [150, 24, 160, 80],
                    NodeKind::Scrollbar { vertical: true },
                ),
                node("edit_chat", [0, 84, 120, 104], NodeKind::Entry(entry)),
                button("btn_chat", [120, 84, 160, 104]),
            ],
        );
        let folded = window(20, vec![button("btn_open", [140, 0, 160, 20])]);
        let mut f = Fixture::new(
            "",
            &[
                (
                    OPEN,
                    &[
                        "btn_bar",
                        "btn_close",
                        "btn_hide",
                        "scroll",
                        "btn_chat",
                        "exit_id",
                        "edit_chat",
                        "exit_chat",
                    ],
                ),
                (FOLDED, &["btn_bar", "exit_id", "btn_open"]),
            ],
            |source| {
                source.insert(
                    MANIFEST_ID,
                    "name='social-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social','hud','ui']",
                );
                source.insert("profile/ui.toml", "copy_reverses_children = true");
                source.insert("profile/hud.toml", format!("{DEFAULT_HUD}\n{hud}"));
                source.insert(format!("ui/{OPEN}.cslayout"), open);
                source.insert(format!("ui/{FOLDED}.cslayout"), folded);
            },
        );
        assert_eq!(
            f.front
                .content
                .profile
                .bool(cs_profile::engine::ui::COPY_REVERSES_CHILDREN),
            Some(true)
        );
        // The front end's own text layout (the output's rows) and these draws use one synthetic font.
        f.front.controls = controls();
        f.reply(Reply::FriendList(p::FriendList {
            friends: vec![p::FriendEntry {
                name: "Mica".into(),
                online: true,
                party: false,
            }],
        }));
        f
    }

    fn controls() -> Controls {
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'").unwrap();
        Controls::new(
            TextEngine::new(font_roles, |_| Some(font.clone())).unwrap(),
            Default::default(),
        )
    }

    /// What a window's draw list shows, in drawing order: images by texture, glyphs by the control whose
    /// rectangle holds them and their colour.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum Drawn {
        Image(String),
        Glyph(&'static str, u32),
    }

    pub(super) fn draw(f: &Fixture, id: WindowId) -> Vec<Drawn> {
        let mut controls = controls();
        let tree = &f.front.ui.windows.window(id).unwrap().tree;
        let rect = |path| {
            f.front
                .whisper_node(id, path)
                .and_then(|node| tree.node(node))
                .map(|node| node.rect.map(|axis| axis as f32))
        };
        let areas = [("exit_id", rect("exit_id")), ("exit_chat", rect("exit_chat"))];
        let mut list = UiDrawList::default();
        controls.draw_layout(tree, &mut list).unwrap();
        list.quads
            .iter()
            .filter_map(|quad| match &quad.texture {
                UiTexture::GlyphAtlas(_) => {
                    let [l, t, r, b] = quad.rect;
                    let [x, y] = [(l + r) / 2.0, (t + b) / 2.0];
                    areas.iter().find_map(|&(name, area)| {
                        area.filter(|&[l, t, r, b]| x >= l && x < r && y >= t && y < b)
                            .map(|_| Drawn::Glyph(name, quad.colour))
                    })
                }
                texture => texture.asset_id().map(|id| Drawn::Image(id.to_owned())),
            })
            .collect()
    }

    /// The glyph colours `control` draws, and whether any image is drawn after its first glyph (covering it).
    pub(super) fn glyphs(drawn: &[Drawn], control: &str) -> (Vec<u32>, bool) {
        let first = drawn
            .iter()
            .position(|item| matches!(item, Drawn::Glyph(name, _) if *name == control));
        let colours = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Glyph(name, colour) if *name == control => Some(*colour),
                _ => None,
            })
            .collect();
        let covered =
            first.is_some_and(|first| drawn[first..].iter().any(|item| matches!(item, Drawn::Image(_))));
        (colours, covered)
    }

    /// The bar images drawn, and whether the background is drawn after the bar's image (over it).
    pub(super) fn bar(drawn: &[Drawn]) -> (Vec<&str>, bool) {
        let images: Vec<_> = drawn
            .iter()
            .filter_map(|item| match item {
                Drawn::Image(id) if BAR.contains(&id.as_str()) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        let at = |id: &str| drawn.iter().position(|item| *item == Drawn::Image(id.into()));
        let covered = images
            .first()
            .and_then(|&image| at(image))
            .is_some_and(|image| at(BACK).is_none_or(|back| back > image));
        (images, covered)
    }

    /// The output's font cell height, as the window lays out its rows.
    pub(super) fn line_height(f: &mut Fixture, id: WindowId) -> f32 {
        let output = f.front.whisper_node(id, "exit_chat").unwrap();
        let front = &mut f.front;
        let tree = &front.ui.windows.window(id).unwrap().tree;
        let NodeKind::Text(spec) = &tree.node(output).unwrap().kind else {
            panic!("expected a text output");
        };
        let line = front
            .controls
            .text_metrics()
            .measure(&spec.font, tree.scale().factor() as f32, "M")
            .line_height;
        assert!(line > 1.0, "the fixture font lays out the rows");
        line
    }

    /// The top of the highest glyph `control` draws.
    pub(super) fn glyph_top(f: &Fixture, id: WindowId, control: &str) -> Option<f32> {
        let mut controls = controls();
        let tree = &f.front.ui.windows.window(id).unwrap().tree;
        let [l, t, r, b] = tree
            .node(f.front.whisper_node(id, control)?)?
            .rect
            .map(|axis| axis as f32);
        let mut list = UiDrawList::default();
        controls.draw_layout(tree, &mut list).unwrap();
        list.quads
            .iter()
            .filter(|quad| matches!(quad.texture, UiTexture::GlyphAtlas(_)))
            .map(|quad| quad.rect)
            .filter(|&[ql, qt, qr, qb]| {
                (ql + qr) / 2.0 >= l && (ql + qr) / 2.0 < r && (qt + qb) / 2.0 >= t && (qt + qb) / 2.0 < b
            })
            .map(|[_, top, ..]| top)
            .reduce(f32::min)
    }

    struct Platform;

    impl UiPlatform for Platform {
        fn set_ime_allowed(&mut self, _allowed: bool) {}
        fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
        fn set_ime_cursor_area(&mut self, _rect: layout::Rect) {}
        fn clipboard_text(&mut self) -> Option<String> {
            None
        }
        fn set_clipboard_text(&mut self, _text: &str) {}
        fn set_cursor_shape(&mut self, _shape: CursorShape) {}
    }

    /// One mouse frame through the UI's window walk with the front end's controls.
    pub(super) fn mouse(f: &mut Fixture, [x, y]: [i32; 2], left: MouseButtonState) -> UiFrame {
        let input = UiInput {
            cursor: Some(CursorPosition {
                x: f64::from(x),
                y: f64::from(y),
            }),
            left,
            ..UiInput::default()
        };
        let front = &mut f.front;
        front
            .ui
            .frame_sampled(input, Duration::ZERO, &mut Platform, &mut front.controls)
    }

    /// The left button pressed this frame, held from an earlier one, or released.
    pub(super) fn left(press: bool, held: bool, release: bool) -> MouseButtonState {
        MouseButtonState {
            press,
            held,
            release,
            ..MouseButtonState::default()
        }
    }
}

// CSC-125: outside its flash the bar draws its normal image, in the full window and in the folded bar, and
// nothing in the window is drawn over it; a flashing bar alternates the pressed and disabled images.
#[test]
fn t_csc_125_bar_draws_its_normal_image_unless_flashing() {
    let mut f = drawn::fixture("");
    incoming(&mut f, "Elm", "Hello");
    let (open, bar) = (pair(&f, 0).open, pair(&f, 0).bar);
    for (now, image) in [(0.5, "ui/bar_pressed.ktx2"), (1.5, "ui/bar_disabled.ktx2")] {
        f.at(now);
        f.front.advance_whispers();
        assert_eq!(
            drawn::bar(&drawn::draw(&f, bar)),
            (vec![image], false),
            "flashing at {now}"
        );
    }
    click(&mut f, bar, "btn_open");
    assert_eq!(
        drawn::bar(&drawn::draw(&f, open)),
        (vec!["ui/bar_normal.ktx2"], false)
    );
    f.front.whisper_input(&UiFrame::default(), Some(open));
    assert!(visible(&f, bar));
    f.at(2.5);
    f.front.advance_whispers();
    assert_eq!(
        drawn::bar(&drawn::draw(&f, bar)),
        (vec!["ui/bar_normal.ktx2"], false)
    );
}

// CSC-125, CSC-126: the bar is not a button: a press on it and a drag move the window by the root drag
// gesture, and its release is no click.
#[test]
fn t_csc_126_dragging_by_the_bar_moves_the_folded_bar_without_a_click() {
    let mut f = drawn::fixture("");
    incoming(&mut f, "Elm", "Hello");
    let bar = pair(&f, 0).bar;
    let button = f.front.whisper_node(bar, "btn_bar").unwrap();
    let [l, t, ..] = f.front.ui.windows.window(bar).unwrap().rect();
    let start = [l + 10, t + 10];
    let mut events = Vec::new();
    for (point, left) in [
        (start, drawn::left(true, true, false)),
        ([start[0] + 30, start[1] - 40], drawn::left(false, true, false)),
        ([start[0] + 30, start[1] - 40], drawn::left(false, false, true)),
    ] {
        let frame = drawn::mouse(&mut f, point, left);
        events.extend(frame.events);
        if left.held {
            f.front.advance_whispers();
        }
    }
    let [x, y, ..] = f.front.ui.windows.window(bar).unwrap().rect();
    assert_eq!([x, y], [l + 30, t - 40]);
    assert!(!events.contains(&UiEvent::Click { node: button }));
    assert!(pair(&f, 0).dragged);
    f.front.advance_whispers();
    let [x, y, ..] = f.front.ui.windows.window(bar).unwrap().rect();
    assert_eq!([x, y], [l + 30, t - 40], "a dragged bar keeps its place");
}

// CSC-123: the partner's name is drawn in both windows, in its colour, after (above) the bar's artwork.
#[test]
fn t_csc_123_partner_name_draws_above_the_bar_in_both_windows() {
    let mut f = drawn::fixture("");
    incoming(&mut f, "Mica", "Hello");
    let (open, bar) = (pair(&f, 0).open, pair(&f, 0).bar);
    let settings = HudSettings::from_profile(&f.front.content.profile);
    let (colours, covered) = drawn::glyphs(&drawn::draw(&f, bar), "exit_id");
    assert!(!colours.is_empty(), "the folded bar draws the name");
    assert!(
        colours
            .iter()
            .all(|&colour| colour == settings.whisper_friend_name)
    );
    assert!(!covered, "nothing is drawn over the folded bar's name");
    click(&mut f, bar, "btn_open");
    let (colours, covered) = drawn::glyphs(&drawn::draw(&f, open), "exit_id");
    assert!(!colours.is_empty(), "the full window draws the name");
    assert!(
        colours
            .iter()
            .all(|&colour| colour == settings.whisper_friend_name)
    );
    assert!(!covered, "nothing is drawn over the full window's name");
}

// CSC-122, HUD-121: an incoming line draws in exactly the `hud.whisper` text colour, other and friend, with
// nothing drawn over it.
#[test]
fn t_csc_122_lines_draw_in_the_exact_whisper_text_colours() {
    let mut f = drawn::fixture("");
    let settings = HudSettings::from_profile(&f.front.content.profile);
    assert_eq!(
        [settings.whisper_other_text, settings.whisper_friend_text],
        [0xffffff00, 0xff80ff80]
    );
    for (index, from, colour) in [(0, "Elm", 0xffffff00), (1, "Mica", 0xff80ff80)] {
        incoming(&mut f, from, "Hello there");
        let (open, bar) = (pair(&f, index).open, pair(&f, index).bar);
        click(&mut f, bar, "btn_open");
        let (colours, covered) = drawn::glyphs(&drawn::draw(&f, open), "exit_chat");
        assert!(!colours.is_empty(), "{from}'s line is drawn");
        assert!(
            colours.iter().all(|&drawn| drawn == colour),
            "{from}: {colours:x?}"
        );
        assert!(!covered, "nothing is drawn over {from}'s line");
    }
}

// CSC-121, HUD-121: every full window starts with its top-left at the anchor, whether its pair came from
// choosing or from a line, and keeps its place: `btn_open` shows it there, not at its (stacked) bar, and a
// window the player moved stays where they put it.
#[test]
fn t_csc_121_full_windows_open_at_the_anchor_and_keep_their_place() {
    let mut f = fixture("", "whisper.x=25\nwhisper.above_bottom=300");
    f.front.choose_social_whisper("Mica");
    let rect = |f: &Fixture, id| f.front.ui.windows.window(id).unwrap().rect();
    let [x, y, ..] = rect(&f, pair(&f, 0).open);
    assert_eq!([x, y], [25, 180]);
    incoming(&mut f, "Elm", "First");
    incoming(&mut f, "Ash", "Second");
    let (open, bar) = (pair(&f, 1).open, pair(&f, 1).bar);
    let [_, bar_top, ..] = rect(&f, bar);
    assert_ne!(bar_top, 180, "Elm's bar is stacked above Ash's");
    click(&mut f, bar, "btn_open");
    assert!(visible(&f, open));
    let [x, y, ..] = rect(&f, open);
    assert_eq!([x, y], [25, 180]);
    f.front.ui.windows.move_to(open, [200, 40]);
    click(&mut f, open, "btn_hide");
    click(&mut f, bar, "btn_open");
    let [x, y, ..] = rect(&f, open);
    assert_eq!([x, y], [200, 40]);
}

// CSC-122: the player's own lines and a `ChatFail` show as the text alone, without the chat line form.
#[test]
fn t_csc_122_own_and_failure_lines_are_the_text_alone() {
    let mut f = fixture("", "");
    f.front.choose_social_whisper("Mica");
    let open = pair(&f, 0).open;
    let entry = f.front.whisper_node(open, "edit_chat").unwrap();
    let tree = &mut f.front.ui.windows.window_mut(open).unwrap().tree;
    tree.node_mut(entry).unwrap().text = Some("Hi there".into());
    click(&mut f, open, "btn_chat");
    assert_eq!(f.requests().len(), 1);
    assert_eq!(pair(&f, 0).lines.back().unwrap().0, "Hi there");
    f.reply(Reply::ChatFail(p::ChatFail {
        reason: p::ChatFailReason::NoSuchPlayer,
    }));
    let pair = pair(&f, 0);
    assert_eq!(pair.lines.len(), 2);
    let failure = &pair.lines[1].0;
    assert!(!failure.is_empty());
    assert_ne!(failure, &f.front.social_chat_line(f.front.social_name(), failure));
    assert!(!failure.contains(": "), "{failure}");
}

// CSC-122: lines fill `exit_chat` from the top, the first line on the top row, and scroll once they pass the
// bottom row.
#[test]
fn t_csc_122_lines_fill_the_output_from_the_top_and_then_scroll() {
    let mut f = drawn::fixture("");
    f.front.choose_social_whisper("Mica");
    let open = pair(&f, 0).open;
    let rows = |f: &Fixture| {
        let ControlState::Text(output) = &node(f, open, "exit_chat").control else {
            panic!("expected a text output");
        };
        output
            .rows
            .clone()
            .unwrap()
            .into_iter()
            .map(|(line, _)| line)
            .collect::<Vec<_>>()
    };
    let [_, top, _, bottom] = node(&f, open, "exit_chat").rect;
    let cell = drawn::line_height(&mut f, open);
    let capacity = ((bottom - top) as f32 / cell) as usize;
    assert!(capacity >= 2, "{capacity} rows");
    let own = |f: &mut Fixture, text: &str| {
        let entry = f.front.whisper_node(open, "edit_chat").unwrap();
        let tree = &mut f.front.ui.windows.window_mut(open).unwrap().tree;
        tree.node_mut(entry).unwrap().text = Some(text.into());
        click(f, open, "btn_chat");
    };
    own(&mut f, "Line 1");
    assert_eq!(rows(&f), ["Line 1"]);
    let first = drawn::glyph_top(&f, open, "exit_chat").unwrap();
    assert!(
        first >= top as f32 && first < top as f32 + cell,
        "{first} in {top}..{}",
        top as f32 + cell
    );
    for number in 2..=capacity + 2 {
        own(&mut f, &format!("Line {number}"));
    }
    let expected: Vec<_> = (3..=capacity + 2)
        .map(|number| format!("Line {number}"))
        .collect();
    assert_eq!(rows(&f), expected);
    // CSC-124: a right click on the top row while typing copies that row's line.
    let entry = f.front.whisper_node(open, "edit_chat").unwrap();
    let output = f.front.whisper_node(open, "exit_chat").unwrap();
    let [left, ..] = node(&f, open, "exit_chat").rect;
    let tree = &mut f.front.ui.windows.window_mut(open).unwrap().tree;
    tree.focus_entry(Some(entry));
    f.front.whisper_input(
        &UiFrame {
            events: vec![UiEvent::RightClick { node: output }],
            input: cs_ui::input::UiInput {
                cursor: Some(cs_ui::input::CursorPosition {
                    x: f64::from(left + 5),
                    y: f64::from(top) + 2.0,
                }),
                ..Default::default()
            },
            ..Default::default()
        },
        None,
    );
    assert_eq!(
        node(&f, open, "edit_chat").text.as_deref(),
        Some(expected[0].as_str())
    );
}

// CSC-122, HUD-104: an incoming line, from a partner shown under their own name or under a nation alias, and
// the player's own echo of a whisper sent from the main chat show as the text alone in the whisper window; a
// line routed to the main chat while no window can take it keeps the chat line form.
#[test]
fn t_csc_122_incoming_lines_are_the_text_alone_and_the_chat_fallback_keeps_its_form() {
    let mut f = fixture_with(
        "",
        "whisper.max=2\nalias = [{ zones = [7], names = ['hud.fixture.alias_a', 'hud.fixture.alias_b'] }]",
        "\"hud.fixture.alias_a\"='Friendly'\n\"hud.fixture.alias_b\"='Stranger'",
    );
    let receive = |f: &mut Fixture, from: &str, to: Option<&str>, nation: u8, text: &str| {
        f.reply(Reply::ChatReceive(p::ChatReceive {
            channel: p::ChatChannel::Whisper,
            from_id: None,
            from: from.into(),
            text: text.into(),
            sender: Some(p::ChatSender { nation, gm: false }),
            to: to.map(Into::into),
        }));
    };
    receive(&mut f, "Mica", None, 1, "Hello");
    receive(&mut f, "Briar", None, 2, "Psst");
    receive(&mut f, "Aster", Some("Mica"), 1, "Hi back");
    let text = |f: &Fixture, index| {
        pair(f, index)
            .lines
            .iter()
            .map(|(line, _)| line.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(pair(&f, 1).name, "Briar");
    assert_eq!(text(&f, 0), ["Hello", "Hi back"]);
    assert_eq!(text(&f, 1), ["Psst"]);
    f.front.choose_social_whisper("Mica");
    f.front.choose_social_whisper("Briar");
    receive(&mut f, "Elm", None, 1, "Over here");
    receive(&mut f, "Ash", None, 2, "Boo");
    assert_eq!(f.front.social.whispers.pairs.len(), 2);
    let lines: Vec<_> = f
        .front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect();
    for expected in ["Elm: Over here", "Stranger: Boo"] {
        assert!(
            lines.iter().any(|line| line == expected),
            "{expected} in {lines:?}"
        );
    }
}
