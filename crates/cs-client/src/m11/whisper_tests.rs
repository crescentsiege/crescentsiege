use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

use super::*;
use crate::front::social_test::{DEFAULT_HUD, Fixture};

fn fixture(config: &str, hud: &str) -> Fixture {
    Fixture::new(
        config,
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
            ("name_change", &["text_explanation"]),
        ],
        |source| {
            source.insert("profile/hud.toml", format!("{DEFAULT_HUD}\n{hud}"));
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
    let mut f = fixture("", "whisper.max=2\nwhisper.x=25\nwhisper.above_bottom=30");
    f.front.choose_social_whisper("Mica");
    let open = pair(&f, 0).open;
    f.front.choose_social_whisper("MICA");
    assert_eq!(f.front.social.whispers.pairs.len(), 1);
    let [x, _, _, bottom] = f.front.ui.windows.window(open).unwrap().rect();
    assert_eq!([x, bottom], [25, 450]);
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
    assert_eq!(pair(&f, 0).lines.back().unwrap().1, 0xff334455);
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
    let mut f = fixture("", "whisper.max=5\nwhisper.x=12\nwhisper.above_bottom=25");
    for name in ["Mica", "Elm", "Ash", "Briar"] {
        incoming(&mut f, name, "Hello");
    }
    let rect = |index| f.front.ui.windows.window(pair(&f, index).bar).unwrap().rect();
    assert_eq!(rect(3), [12, 335, 172, 455]);
    assert_eq!(rect(2), [12, 215, 172, 335]);
    assert_eq!(rect(1), [12, 95, 172, 215]);
    assert_eq!(rect(0), [172, 335, 332, 455]);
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
