use super::*;

use cs_client::session::messages::{ChatChannel, ChatFailReason, ChatSender, SystemMessageStyle};
use cs_formats::{
    layout::{self, ButtonMode, NodeKind},
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_platform::input::{TextEvent, WheelSource, WheelSteps};
use cs_profile::{ProfileSource, engine::controls::BINDINGS_FILE};

const CHAT: &str = r#"
chat.max_input = 32
chat.history = 4
chat.scrollback = 6
chat.repeat_count = 3
chat.age = 0.4
chat.fade = 0.2
chat.stretch = ["text0", "text_message", "base_area"]
chat.tabs = [{ button = "all", channels = ["say", "whisper", "shout", "system"] }, { button = "only_say", channels = ["say"] }]
chat.channels = [
    { name = "say", receive = ["say"], send = "say", button = "say" },
    { name = "shout", receive = ["shout"], send = "shout", prefix = "!", button = "shout", label = "hud.fixture.shout_label", filter_toggle = "show_shout", blocked_text = "hud.fixture.hidden", colour = 4278255360, garble = true },
    { name = "whisper", receive = ["whisper"], send = "whisper", prefix = "@", route = "whisper", button = "whisper", filter_toggle = "show_whisper", repeat_block = false },
    { name = "system", route = "info", word_filter = false },
    { name = "top", receive = ["gm"], route = "top_notice", notice = { queue = 1, passes = 2 } },
    { name = "centre", receive = ["nation"], route = "centre" },
    { name = "ticker", receive = ["party"], route = "ticker" },
    { name = "drop", receive = ["command"], route = "drop" },
    { name = "clan", send = "clan", receive = ["clan"] },
    { name = "stall", receive = ["stall"], prefix = "$" },
]
"#;

fn source(extra: &str) -> MemorySource {
    chat_source(CHAT, extra)
}

fn chat_source(chat: &str, extra: &str) -> MemorySource {
    let mut source = fixture::source_with_strings(
        &format!("{chat}\n{extra}"),
        false,
        r#"
"hud.chat.line" = "{name} {text}"
"hud.fixture.hidden" = "Hidden channel"
"hud.fixture.alias" = "Stranger"
"hud.fixture.local" = "first"
"hud.fixture.multi" = "first second"
"hud.fixture.camera" = "camera"
"hud.fixture.factor" = "factor"
"hud.fixture.gm" = "tele"
"hud.fixture.clan" = "guildmsg"
"hud.fixture.unlisted" = "staff"
"hud.fixture.say" = "Say"
"hud.fixture.whisper_name" = "contact"
"hud.fixture.shout_label" = "Loud"
"hud.cmd.unavailable" = "Service unavailable"
"hud.chat.hidden" = "Chat is hidden"
"#,
    )
    .unwrap();
    let mut bindings = source.read(BINDINGS_FILE, 32 * 1024).unwrap();
    bindings.extend_from_slice(b"\n[[bind]]\naction='chat_insert_target'\nkeys=['F11']\n");
    source.insert(BINDINGS_FILE, bindings);
    for (file, output) in [("chat", "text0"), ("info_box", "text_message")] {
        let asset = format!("ui/hud/{file}.cslayout");
        let mut layout = layout::read(&source.read(&asset, 128 * 1024).unwrap()).unwrap();
        layout.root.drag = Some([0, 0, 240, 15]);
        let mut button = layout.root.find_child("btn_option").unwrap().clone();
        button.kind = NodeKind::Button {
            mode: ButtonMode::Push,
            hit: None,
        };
        for (i, id) in [
            "btn_option",
            "btn_chat_lock",
            "btn_msgwnd_lock",
            "btn_filter",
            "say",
            "shout",
            "whisper",
            "all",
            "only_say",
        ]
        .iter()
        .enumerate()
        {
            let x = if file == "info_box" && *id == "btn_option" {
                216
            } else {
                (i as i32) * 24
            };
            let mut node = button.clone();
            node.id = (*id).into();
            node.hidden = *id == "btn_option";
            node.rect = [x, 0, x + 20, 13];
            layout.root.children.retain(|node| node.id != *id);
            layout.root.children.push(node);
        }
        let index = layout
            .root
            .children
            .iter()
            .position(|node| node.id == "img_sizechange")
            .unwrap();
        let mut handle = layout.root.children.remove(index);
        handle.rect = if file == "chat" {
            [218, 0, 240, 14]
        } else {
            [0, 15, 14, 29]
        };
        handle.kind = NodeKind::Image {
            texture: None,
            uv: [0.0; 4],
            animated: false,
            fps: 0.0,
        };
        layout.root.children.push(handle);
        for node in &mut layout.root.children {
            if matches!(node.kind, NodeKind::Static) {
                node.kind = NodeKind::Window { styles: vec![] };
            }
            if node.id == "base_chat" {
                node.rect = [0, 0, 240, 110];
            }
        }
        let filters = layout
            .root
            .children
            .iter_mut()
            .find(|node| node.id == "base_filter");
        if let Some(filters) = filters {
            filters.kind = NodeKind::Window { styles: vec![] };
            filters.rect = [0, 15, 100, 31];
            for (id, rect) in [("show_shout", [0, 0, 25, 14]), ("show_whisper", [30, 0, 60, 14])] {
                let mut node = button.clone();
                node.id = id.into();
                node.rect = rect;
                filters.children.push(node);
            }
        }
        let mut spec = match &layout.root.find_child("edit0").map(|node| &node.kind) {
            Some(NodeKind::Entry(entry)) => entry.text.clone(),
            _ => {
                let chat = layout::read(&source.read("ui/hud/chat.cslayout", 128 * 1024).unwrap()).unwrap();
                let NodeKind::Entry(entry) = &chat.root.find_child("edit0").unwrap().kind else {
                    unreachable!()
                };
                entry.text.clone()
            }
        };
        spec.text = None;
        let output = layout
            .root
            .children
            .iter_mut()
            .find(|node| node.id == output)
            .unwrap();
        output.kind = NodeKind::Text(spec);
        output.rect = [0, 35, 240, 79];
        source.insert(asset, layout::write(&layout).unwrap());
    }
    source.insert(
        "fonts/chat-fixture.ttf",
        include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf").to_vec(),
    );
    let tables = engine::engine_tables().unwrap();
    let mut blocked = TableBuilder::new(tables.get("chat_filter").unwrap());
    for word in ["bad", "badly", "Straße"] {
        blocked.push_row(RowInput::new(()).with("word", word));
    }
    source.with(
        "tables/chat_filter.cstbl",
        blocked.finish(&NoResolver).unwrap().bytes(),
    )
}

fn received(
    channel: ChatChannel,
    from_id: Option<u32>,
    from: &str,
    value: &str,
    nation: u8,
    gm: bool,
) -> ServerMessage {
    ServerMessage::ChatReceive {
        channel,
        from_id,
        from: from.into(),
        text: value.into(),
        sender: Some(ChatSender { nation, gm }),
        to: None,
    }
}

fn box_message(style: SystemMessageStyle) -> ServerMessage {
    ServerMessage::SystemMessage {
        text: "hud.fixture.hidden".parse().unwrap(),
        args: vec![],
        style,
    }
}

fn script(messages: impl IntoIterator<Item = ServerMessage>) -> WorldScript {
    messages
        .into_iter()
        .enumerate()
        .fold(WorldScript::new(OWN), |script, (i, message)| {
            script.on_send(
                ClientMessage::Emote {
                    action: 800 + i as u16,
                },
                [(0, message)],
            )
        })
}

fn trigger(session: &mut Session, i: u16) {
    session.trigger(800 + i);
}

fn rows(session: &Session, info: bool) -> &[(String, u32)] {
    let output = if info {
        session.node("info_box", &["text_message"])
    } else {
        session.node("chat", &["text0"])
    };
    let ControlState::Text(output) = &output.control else {
        unreachable!()
    };
    output.rows.as_deref().unwrap()
}

fn log(session: &Session, info: bool) -> Vec<Line> {
    session
        .host
        .front
        .hud()
        .unwrap()
        .chat_lines(info)
        .cloned()
        .collect()
}

fn input(session: &mut Session, event: TextEvent) {
    session.front().queue_input(InputEvent::Text(event));
    session.advance(1);
}

fn key(session: &mut Session, code: KeyCode, logical: NamedKey) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        session.front().queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(logical),
            state,
            location: Default::default(),
            repeat: false,
            synthetic: false,
        }));
        session.advance(1);
    }
}

fn entry(session: &Session) -> &str {
    session
        .node("chat", &["edit0"])
        .text
        .as_deref()
        .unwrap_or_default()
}

fn focused(session: &Session) -> bool {
    session.window("chat").tree.focused_entry().is_some()
}

fn enter(session: &mut Session) {
    key(session, KeyCode::Enter, NamedKey::Enter);
}

fn line(session: &mut Session, value: &str) {
    if !focused(session) {
        enter(session);
    }
    key(session, KeyCode::Backspace, NamedKey::Backspace);
    input(session, TextEvent::Chars(value.into()));
    enter(session);
}

fn sent(session: &Session) -> Vec<ClientMessage> {
    session
        .recording
        .messages()
        .into_iter()
        .map(|record| record.message)
        .filter(|message| !matches!(message, ClientMessage::Emote { action } if *action >= 800))
        .collect()
}

#[test]
fn t_hud_10_receive_pipeline_routes_own_echoes_and_system_styles() {
    use ChatChannel::*;
    let settings = r#"
chat.filter_lowercase = true
chat.garble_enemy = true
alias = [{ zones = [14], names = ["hud.fixture.say", "hud.fixture.alias"] }]
[notices.fixture]
show = "chat"
channel = "say"
named = true
word_filter = true
"#;
    let mut session = Session::new(
        &source(settings),
        script([
            received(Say, Some(OTHER), "Remote", "BAD LY\nSTRASSE END", 2, false),
            received(Shout, Some(OTHER), "Remote", "abc", 2, false),
            received(Shout, Some(OTHER), "Staff", "clean", 2, true),
            received(Shout, Some(OWN), "Test Player", "echo", 1, false),
            received(Gm, None, "", "a", 1, false),
            received(Nation, None, "", "b", 1, false),
            received(Party, None, "", "c", 1, false),
            received(Command, None, "", "discard", 1, false),
            box_message(SystemMessageStyle::Chat),
            box_message(SystemMessageStyle::Banner),
            box_message(SystemMessageStyle::Box),
            ServerMessage::Notice {
                kind: "fixture".into(),
                text: None,
                args: vec![],
                literal: Some("BAD [b]literal".into()),
                from: Some("Notice".into()),
            },
            ServerMessage::ChatFail {
                reason: ChatFailReason::Blocked,
            },
            ServerMessage::ZoneRules {
                zone: 14,
                hostility: None,
                trade_other_nations: false,
                talk_other_nations: true,
                tax_percent: 0,
                flags: 0,
            },
            received(Shout, Some(OTHER), "Remote", "can talk", 2, false),
            received(Say, Some(OTHER), "Remote", "blocked sender", 2, false),
        ]),
    );
    trigger(&mut session, 0);
    assert_eq!(log(&session, false)[0].text, "Stranger *** **_******* end");
    trigger(&mut session, 1);
    // HUD-103: the HUD's choices draw from ENG-100's HUD stream, seeded with the presentation seed (0 here).
    let mut random = cs_world::effects::random::Pcg32::new(0, cs_world::effects::random::streams::HUD);
    let expected = (0..3)
        .map(|_| char::from(b'!' + random.integer(10) as u8))
        .collect::<String>();
    let garbled = &log(&session, false)[1].text;
    assert_eq!(&garbled[..9], "Stranger ");
    assert_eq!(&garbled[9..], expected);
    session.front().set_chat_blocked_names(&["staff".into()]);
    trigger(&mut session, 2);
    assert_eq!(
        log(&session, false).last().unwrap(),
        &Line {
            text: "Staff clean".into(),
            colour: 0xffcd9bff
        }
    );
    trigger(&mut session, 3);
    enter(&mut session);
    assert_eq!(entry(&session), "!");
    enter(&mut session);
    for i in 4..=14 {
        trigger(&mut session, i);
        if i == 10 {
            assert_eq!(
                session.host.front.ui.messages.focused().unwrap().request().role,
                "system.message"
            );
            enter(&mut session);
        }
    }
    let routes: Vec<_> = session
        .front()
        .take_hud_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::ChatNotice { route, .. } => Some(route),
            _ => None,
        })
        .collect();
    use cs_profile::engine::hud::ChatRoute;
    assert_eq!(
        routes,
        [ChatRoute::TopNotice, ChatRoute::Centre, ChatRoute::Ticker]
    );
    assert!(
        log(&session, true)
            .iter()
            .any(|line| line.text == "Hidden channel")
    );
    assert!(
        session
            .front()
            .take_world_messages()
            .iter()
            .any(|(style, _)| *style == SystemMessageStyle::Banner)
    );
    assert!(
        log(&session, false)
            .iter()
            .any(|line| line.text == "Notice *** [b]literal")
    );
    assert!(log(&session, false).last().unwrap().text.ends_with("can talk"));
    let count = log(&session, false).len();
    session.front().set_chat_blocked_names(&["rEMOTE".into()]);
    trigger(&mut session, 15);
    assert_eq!(log(&session, false).len(), count);
}

#[test]
fn t_hud_11_output_views_resize_filters_history_and_repeat() {
    let mut session = Session::new(
        &source(""),
        script((0..7).map(|i| {
            let value = if i == 6 {
                "VeryLongRow".repeat(60)
            } else {
                format!("Line {i}")
            };
            received(
                if i % 2 == 0 {
                    ChatChannel::Shout
                } else {
                    ChatChannel::Say
                },
                None,
                "Remote",
                &value,
                1,
                false,
            )
        })),
    );
    for i in 0..7 {
        trigger(&mut session, i);
    }
    assert_eq!(log(&session, false).len(), 6);
    assert!(log(&session, false).first().unwrap().text.ends_with("Line 1"));
    assert!(rows(&session, false).len() >= 2);
    let outgoing = log(&session, false).last().unwrap().text.len();
    assert!(rows(&session, false).iter().map(|row| row.0.len()).sum::<usize>() < outgoing);
    session.button("chat", &["only_say"]);
    assert!(rows(&session, false).iter().all(|row| row.1 == 0xffffffff));
    session.button("chat", &["all"]);
    let newest = rows(&session, false).to_vec();
    let [l, t, _, _] = session.node("chat", &["text0"]).rect;
    session
        .front()
        .queue_input(InputEvent::CursorMoved(CursorPosition {
            x: f64::from(l + 1),
            y: f64::from(t + 1),
        }));
    session.front().queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 5.0,
        source: WheelSource::Lines,
    }));
    session.advance(1);
    assert_ne!(rows(&session, false), newest);

    let ui = &mut session.front().ui.windows;
    ui.move_to(ui.named_window("chat").unwrap(), [300, 160]);
    let [l, t, r, b] = session.window("chat").rect();
    session.drag([r - 8, t + 6], [r + 150, t - 30]);
    let grown = session.window("chat").rect();
    assert_eq!([grown[0], grown[3]], [l, b]);
    assert!(
        grown[2] > r && grown[1] < t,
        "initial height {t}..{b}, grown region {grown:?}"
    );
    session.button("chat", &["btn_chat_lock"]);
    session.mouse([grown[2] - 8, grown[1] + 6], ButtonState::Pressed);
    session.mouse([grown[2] + 50, grown[1] - 20], ButtonState::Released);
    assert_eq!(session.window("chat").rect(), grown);
    let saved = session.front().current_setting("state.windows").unwrap().clone();
    assert!(saved["chat"]["locked"].as_bool().unwrap());
    session.front().resize_ui([1000, 740], UiScale::default());
    assert_eq!(session.window("chat").rect(), grown);

    session.button("chat", &["btn_filter"]);
    session.button("chat", &["base_filter", "show_shout"]);
    session.button("chat", &["shout"]);
    assert!(
        log(&session, true)
            .iter()
            .any(|line| line.text == "Hidden channel")
    );
    session.button("chat", &["base_filter", "show_whisper"]);
    assert!(sent(&session).contains(&ClientMessage::WhisperBlock { blocked: true }));
    session.button("chat", &["base_filter", "show_whisper"]);
    assert!(sent(&session).contains(&ClientMessage::WhisperBlock { blocked: false }));

    enter(&mut session);
    let [l, _, _, b] = session.node("chat", &["text0"]).rect;
    session.front().queue_input(InputEvent::MouseButton {
        button: MouseButton::Right,
        state: ButtonState::Pressed,
        position: CursorPosition {
            x: f64::from(l + 5),
            y: f64::from(b - 2),
        },
        synthetic: false,
    });
    session.advance(1);
    assert_eq!(entry(&session), "@Remote ");
    enter(&mut session);
    for _ in 0..3 {
        line(&mut session, "repeat");
    }
    for _ in 0..3 {
        line(&mut session, "@Pal repeat");
    }
    let messages = sent(&session);
    assert_eq!(
        messages
            .iter()
            .filter(|message| matches!(
                message,
                ClientMessage::ChatSend {
                    channel: ChatChannel::Say,
                    ..
                }
            ))
            .count(),
        2
    );
    assert_eq!(
        messages
            .iter()
            .filter(|message| matches!(
                message,
                ClientMessage::ChatSend {
                    channel: ChatChannel::Whisper,
                    ..
                }
            ))
            .count(),
        3
    );

    enter(&mut session);
    input(&mut session, TextEvent::Chars("draft".into()));
    key(&mut session, KeyCode::ArrowUp, NamedKey::ArrowUp);
    assert_eq!(entry(&session), "@Pal repeat");
    key(&mut session, KeyCode::ArrowDown, NamedKey::ArrowDown);
    assert_eq!(entry(&session), "draft");
    enter(&mut session);
    session.button("chat", &["btn_option"]);
    session.button("chat", &["btn_option"]);
    assert!(
        rows(&session, false).is_empty(),
        "old lines age out of fading view"
    );
    session.button("chat", &["btn_option"]);
    assert!(
        !session
            .window("chat")
            .tree
            .is_visible(session.window("chat").tree.find(["text0"]).unwrap())
    );
    assert!(
        session
            .window("chat")
            .tree
            .is_visible(session.window("chat").tree.find(["btn_option"]).unwrap())
    );
    enter(&mut session);
    assert!(!focused(&session));
    session.button("chat", &["btn_option"]);
    enter(&mut session);
    assert!(focused(&session));
}

#[test]
fn t_hud_12_sending_whisper_modes_and_localized_commands() {
    for (mode, expected) in [
        ("partner", "Pal"),
        ("first_word", "Other"),
        ("first_word_cut", "Othe"),
    ] {
        let source = source(&format!(
            r#"
chat.whisper_plain = "{mode}"
cmd.list = [
    {{ word = "hud.fixture.local", action = "print", arg = "hud.fixture.hidden" }},
    {{ word = "hud.fixture.multi", action = "emote", arg = 7, standing_only = true }},
    {{ word = "hud.fixture.clan", action = "social", arg = "clan_chat" }},
    {{ word = "hud.fixture.unlisted", action = "emote", arg = 9, gm_level = 2 }},
]
"#
        ));
        let mut session = Session::new(&source, script([]));
        for text in [
            "plain",
            "!shout",
            "/FiRsT",
            "!/FIRST SECOND",
            "$disabled",
            "@Pal",
            "@Pal explicit",
        ] {
            line(&mut session, text);
        }
        assert!(
            log(&session, true)
                .iter()
                .any(|line| line.text == "Hidden channel")
        );
        session.button("chat", &["whisper"]);
        line(&mut session, "Other unprefixed");
        assert!(sent(&session).iter().any(|message| matches!(message, ClientMessage::ChatSend { channel: ChatChannel::Whisper, to: Some(to), .. } if to == expected)));
        let snapshot = sent(&session);
        assert!(snapshot.contains(&ClientMessage::Emote { action: 7 }));
        assert!(snapshot.contains(&ClientMessage::ChatSend {
            channel: ChatChannel::Shout,
            to: None,
            text: "shout".into()
        }));
        assert!(snapshot.contains(&ClientMessage::ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: "plain".into()
        }));
        assert!(
            !snapshot
                .iter()
                .any(|message| matches!(message, ClientMessage::ChatSend { text, .. } if text == "disabled"))
        );
        for cmd in ["/missing a", "/staff"] {
            line(&mut session, cmd);
        }
        assert_eq!(sent(&session), snapshot);
        session.front().input.world.gm_level = 1;
        line(&mut session, "/missing a");
        line(&mut session, "/staff");
        assert!(sent(&session).contains(&ClientMessage::GmCommand {
            line: "missing a".into()
        }));
        assert!(sent(&session).contains(&ClientMessage::GmCommand { line: "staff".into() }));
        session.front().input.world.gm_level = 2;
        line(&mut session, "/staff");
        assert!(sent(&session).contains(&ClientMessage::Emote { action: 9 }));
        line(&mut session, "/guildmsg Mixed Case");
        assert!(sent(&session).contains(&ClientMessage::ChatSend {
            channel: ChatChannel::Clan,
            to: None,
            text: "Mixed Case".into()
        }));
    }

    let source = source(
        r#"cmd.list = [{ word = "hud.fixture.local", action = "print", arg = "hud.fixture.hidden" }]"#,
    )
    .with("strings/fr/hud.toml", "\"hud.fixture.local\" = \"DÉMARRER\"\n");
    let mut translated = Session::localized(&source, script([]), "fr");
    line(&mut translated, "/démarrer");
    assert_eq!(log(&translated, true).last().unwrap().text, "Hidden channel");
}

#[test]
fn t_hud_10_only_sending_chat_echoes_select_a_channel() {
    let mut session = Session::new(
        &source(""),
        script([
            received(ChatChannel::Shout, Some(OWN), "Player", "echo", 1, false),
            received(ChatChannel::Gm, Some(OWN), "Player", "notice", 1, false),
            received(ChatChannel::Stall, Some(OWN), "Player", "advert", 1, false),
            ServerMessage::ChatReceive {
                channel: ChatChannel::Whisper,
                from_id: Some(OWN),
                from: "Player".into(),
                text: "private".into(),
                sender: None,
                to: Some("Pal".into()),
            },
        ]),
    );
    for i in 0..4 {
        trigger(&mut session, i);
        enter(&mut session);
        assert_eq!(entry(&session), "!", "after echo {i}");
        enter(&mut session);
    }
}

#[test]
fn t_hud_11_filter_at_arrival_keeps_previously_shown_lines() {
    for filter_on_arrival in [false, true] {
        let mut session = Session::new(
            &source(&format!("chat.filter_on_arrival={filter_on_arrival}")),
            script(
                ["Before", "During", "After"]
                    .map(|text| received(ChatChannel::Shout, None, "", text, 1, false)),
            ),
        );
        trigger(&mut session, 0);
        session.button("chat", &["btn_filter"]);
        session.button("chat", &["base_filter", "show_shout"]);
        trigger(&mut session, 1);
        assert_eq!(
            rows(&session, false).iter().any(|row| row.0 == "Before"),
            filter_on_arrival
        );
        assert!(rows(&session, false).iter().all(|row| row.0 != "During"));
        session.button("chat", &["base_filter", "show_shout"]);
        trigger(&mut session, 2);
        assert_eq!(
            rows(&session, false).iter().any(|row| row.0 == "During"),
            !filter_on_arrival
        );
        assert!(rows(&session, false).iter().any(|row| row.0 == "After"));
    }
}

#[test]
fn t_hud_11_focused_entry_and_hidden_chat_information() {
    let mut session = Session::new(&source("chat.entry_controls=['edit0']"), script([]));
    let entry_visible = |session: &Session| {
        let tree = &session.window("chat").tree;
        tree.is_visible(tree.find(["edit0"]).unwrap())
    };
    assert!(!entry_visible(&session));
    enter(&mut session);
    assert!(focused(&session) && entry_visible(&session));
    enter(&mut session);
    assert!(!entry_visible(&session));
    for _ in 0..3 {
        session.button("chat", &["btn_option"]);
    }
    enter(&mut session);
    assert!(!focused(&session));
    assert_eq!(
        log(&session, true).last().unwrap(),
        &Line {
            text: "Chat is hidden".into(),
            colour: 0xffff0000
        }
    );
    assert!(log(&session, false).is_empty());
}

#[test]
fn t_hud_11_chat_handles_snap_and_info_docks() {
    let mut session = Session::new(
        &source(
            r#"
chat.drag_handles = [{ control = "say", views = [0, 1] }]
chat.snap = 10
info.drag_handles = [{ control = "btn_option" }]
info.dock = 10
chat.views = [{}, { hide = ["btn_chat_lock", "btn_msgwnd_lock"] }]
"#,
        ),
        script([]),
    );
    let point = |session: &Session, role, control| {
        let [l, t, r, b] = session.node(role, &[control]).rect;
        [(l + r) / 2, (t + b) / 2]
    };
    let put = |session: &mut Session, role, point| {
        let ui = &mut session.front().ui.windows;
        ui.move_to(ui.named_window(role).unwrap(), point);
    };
    put(&mut session, "chat", [100, 150]);
    let chat = session.window("chat").rect();
    let [_, info_top, _, info_bottom] = session.window("info_box").rect();
    put(
        &mut session,
        "info_box",
        [chat[2] + 25, chat[3] - (info_bottom - info_top)],
    );
    let [x, y] = point(&session, "info_box", "btn_option");
    session.drag([x, y], [x - 20, y - 2]);
    let info = session.window("info_box").rect();
    assert_eq!([info[0], info[3]], [chat[2], chat[3]]);
    let [x, y] = point(&session, "chat", "say");
    session.drag([x, y], [x - 92, y + 20]);
    let chat = session.window("chat").rect();
    let info = session.window("info_box").rect();
    assert_eq!(chat[0], 0);
    assert_eq!([info[0], info[3]], [chat[2], chat[3]]);
    let [x, y] = point(&session, "chat", "img_sizechange");
    session.drag([x, y], [x + 25, y - 20]);
    let chat = session.window("chat").rect();
    let info = session.window("info_box").rect();
    assert_eq!([info[0], info[1], info[3]], [chat[2], chat[1], chat[3]]);
    let visible = |session: &Session, role, control| {
        let tree = &session.window(role).tree;
        tree.is_visible(tree.find([control]).unwrap())
    };
    assert!(visible(&session, "info_box", "btn_msgwnd_lock"));
    assert!(visible(&session, "chat", "btn_chat_lock"));
    session.button("info_box", &["btn_option"]);
    assert!(!visible(&session, "info_box", "btn_msgwnd_lock"));
    assert!(!visible(&session, "chat", "btn_chat_lock"));
    let [x, y] = point(&session, "info_box", "btn_option");
    session.drag([x, y], [x + 50, y - 40]);
    let detached = session.window("info_box").rect();
    let [x, y] = point(&session, "chat", "say");
    session.drag([x, y], [x + 30, y]);
    assert_eq!(session.window("info_box").rect(), detached);
}

#[test]
fn t_hud_11_view_hit_control_limits_mouse_capture_and_passes_empty_output() {
    let mut session = Session::new(
        &source("chat.hit=['base_chat','base_chat','btn_option','btn_option']\nchat.pass_through=['text0']"),
        script([]),
    );
    let ui = &mut session.front().ui.windows;
    ui.move_to(ui.named_window("chat").unwrap(), [460, 150]);
    let [x, y, _, _] = session.node("chat", &["text0"]).rect;
    let point = [x + 20, y + 20];
    session.mouse(point, ButtonState::Pressed);
    assert!(session.front().input.frame.mouse.left.press);
    session.mouse(point, ButtonState::Released);
    let [x, y, _, _] = session.node("chat", &["say"]).rect;
    session.mouse([x + 4, y + 4], ButtonState::Pressed);
    assert!(!session.front().input.frame.mouse.left.press);
    session.mouse([x + 4, y + 4], ButtonState::Released);
    for _ in 0..2 {
        session.button("chat", &["btn_option"]);
    }
    let [x, y, _, _] = session.window("chat").rect();
    session.mouse([x + 100, y + 100], ButtonState::Pressed);
    assert!(session.front().input.frame.mouse.left.press);
}

#[test]
fn t_hud_11_channel_colour_applies_to_entry_text_and_label_is_separate() {
    let mut source = source("chat.label_control = 'channel_caption'");
    let asset = "ui/hud/chat.cslayout";
    let mut layout = layout::read(&source.read(asset, 128 * 1024).unwrap()).unwrap();
    let mut caption = layout.root.find_child("text0").unwrap().clone();
    caption.id = "channel_caption".into();
    caption.rect = [110, 16, 230, 32];
    layout.root.children.push(caption);
    source.insert(asset, layout::write(&layout).unwrap());
    let mut session = Session::new(&source, script([]));
    session.button("chat", &["shout"]);
    enter(&mut session);
    input(&mut session, TextEvent::Chars("hello".into()));
    assert_eq!(entry(&session), "!hello");
    assert_eq!(
        session.node("chat", &["channel_caption"]).text.as_deref(),
        Some("Loud")
    );
    let text = session.node("chat", &["edit0", "str_Ch"]);
    let NodeKind::Text(style) = &text.kind else {
        panic!("expected entry text")
    };
    assert_eq!(style.colour, 0xff00ff00);
    assert_ne!(text.text.as_deref(), Some("Loud"));
}

#[test]
fn t_hud_12_whisper_name_and_failure_select() {
    let mut session = Session::new(
        &source(
            r#"
chat.whisper_fail_select = "say"
cmd.list = [{word="hud.fixture.whisper_name", action="whisper_name"}]
"#,
        ),
        script([ServerMessage::ChatFail {
            reason: ChatFailReason::NoSuchPlayer,
        }]),
    );
    session.button("chat", &["whisper"]);
    line(&mut session, "/contact Rowan stray");
    line(&mut session, "/contact");
    line(&mut session, "hello");
    assert!(sent(&session).contains(&ClientMessage::ChatSend {
        channel: ChatChannel::Whisper,
        to: Some("Rowan".into()),
        text: "hello".into(),
    }));
    trigger(&mut session, 0);
    enter(&mut session);
    assert_eq!(entry(&session), "");
}

#[test]
fn t_hud_12_first_word_cut_preserves_single_words_and_ignores_leading_space() {
    let mut session = Session::new(&source("chat.whisper_plain='first_word_cut'"), script([]));
    session.button("chat", &["whisper"]);
    line(&mut session, "Rowan");
    line(&mut session, " ignored words");
    assert!(sent(&session).is_empty());
    // A single word selects a partner without sending. The text-entry path retains it
    // when a subsequent prefixed whisper has a leading space.
    line(&mut session, "@ ignored words");
    assert!(sent(&session).is_empty());
}

#[test]
fn t_hud_13_notice_kinds_choose_word_filter() {
    let mut session = Session::new(
        &source(
            r#"
[notices.filtered]
show = "chat"
word_filter = true
[notices.literal]
show = "chat"
"#,
        ),
        script(["filtered", "literal"].map(|kind| ServerMessage::Notice {
            kind: kind.into(),
            text: None,
            args: vec![],
            literal: Some("bad passage".into()),
            from: None,
        })),
    );
    trigger(&mut session, 0);
    trigger(&mut session, 1);
    let lines: Vec<_> = log(&session, false).into_iter().map(|line| line.text).collect();
    assert_eq!(lines, ["*** passage", "bad passage"]);
}

#[test]
fn t_inp_13_box_priority_ime_always_bindings_escape_and_gm_templates() {
    for (escape, sign) in [(false, 1), (true, -1)] {
        let mut source = source(&format!(
            r#"
coords.z_sign = {sign}
cmd.list = [
    {{ word = "hud.fixture.camera", action = "free_camera", gm_level = 1 }},
    {{ word = "hud.fixture.factor", action = "free_factor", arg = "move", gm_level = 1 }},
    {{ word = "hud.fixture.gm", action = "gm_template", arg = "go {{zone}} {{x}} {{z}} {{target}} {{3}}", gm_level = 1 }},
]
"#
        ));
        let id = cs_profile::MANIFEST_ID;
        let manifest = String::from_utf8(source.read(id, 32 * 1024).unwrap()).unwrap();
        source.insert(id, manifest.replace("'effects'", "'effects', 'controls'"));
        source.insert(
            "profile/controls.toml",
            format!("chat_escape_closes = {escape}\n"),
        );
        let spawn = ServerMessage::EntitySpawn {
            id: OTHER,
            kind: EntityKind::Player,
            template: 0,
            name: "Target".into(),
            nation: 1,
            level: 1,
            position: [0.0; 3],
            heading: 0.0,
            hp_pct: 100,
            state: 0,
            player: Some(SpawnPlayer { race: 1, class: 9 }),
            social: Some(SocialTag {
                clan: None,
                mark: 0,
                room: None,
            }),
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            wear: None,
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        };
        let mut session = Session::new(&source, script([box_message(SystemMessageStyle::Box), spawn]));
        trigger(&mut session, 0);
        enter(&mut session);
        assert!(!focused(&session));
        enter(&mut session);
        assert!(focused(&session));
        input(&mut session, TextEvent::CompositionStart);
        input(
            &mut session,
            TextEvent::CompositionUpdate {
                text: "字".into(),
                cursor: None,
            },
        );
        enter(&mut session);
        assert!(focused(&session));
        assert!(sent(&session).is_empty());
        input(&mut session, TextEvent::CompositionCommit("字".repeat(12)));
        assert_eq!(entry(&session), "字".repeat(10));
        let was_visible = session.front().hud().unwrap().names_visible();
        session.key(KeyCode::KeyN);
        assert_eq!(session.front().hud().unwrap().names_visible(), was_visible);

        key(&mut session, KeyCode::Escape, NamedKey::Escape);
        assert!(!focused(&session));
        assert_eq!(session.window("chat").visible(), escape);
        if !escape {
            let windows = &mut session.front().ui.windows;
            windows.show(windows.named_window("chat").unwrap(), true);
        } else {
            assert!(entry(&session).is_empty());
        }
        trigger(&mut session, 1);
        session
            .front()
            .send_world(ClientMessage::Target { target: Some(OTHER) })
            .unwrap();
        enter(&mut session);
        input(&mut session, TextEvent::Chars("draft".into()));
        assert_eq!(
            session.front().world_entities().unwrap().get(OTHER).unwrap().name,
            "Target"
        );
        key(&mut session, KeyCode::F11, NamedKey::F11);
        assert_eq!(entry(&session), "Target");
        enter(&mut session);

        session.front().input.world.gm_level = 1;
        line(&mut session, "/factor 3");
        assert!(!session.front().world_controls().unwrap().camera.is_free());
        line(&mut session, "/camera");
        assert!(session.front().world_controls().unwrap().camera.is_free());
        line(&mut session, "/factor 3");
        assert_eq!(
            session
                .front()
                .world_controls()
                .unwrap()
                .camera
                .factors()
                .movement,
            3.0
        );
        let count = sent(&session).len();
        line(&mut session, "/tele -2 4");
        assert_eq!(sent(&session).len(), count);
        line(&mut session, "/tele -2 4 now");
        assert!(sent(&session).contains(&ClientMessage::GmCommand {
            // Q-1533: {x} and {z} pass the typed displayed coordinates through, whatever z_sign is.
            line: "go 14 -2 4 Target now".into()
        }));
    }
}

fn gm_threshold_source() -> MemorySource {
    let mut source = source(
        r#"
cmd.list = [
    { word = "hud.fixture.camera", action = "free_camera", gm_level = 1 },
    { word = "hud.fixture.factor", action = "free_factor", arg = "move", gm_level = 1 },
    { word = "hud.fixture.gm", action = "gm_template", arg = "go {1}", gm_level = 1 },
    { word = "hud.fixture.unlisted", action = "gm", gm_level = 1 },
]
"#,
    );
    let id = cs_profile::MANIFEST_ID;
    let manifest = String::from_utf8(source.read(id, 32 * 1024).unwrap()).unwrap();
    source.insert(id, manifest.replace("'effects'", "'effects', 'controls'"));
    source.insert(cs_profile::engine::controls::CONTROLS_FILE, "gm_level = 2");
    source
}

#[test]
fn t_inp_114_free_camera_requires_the_configured_gm_threshold() {
    let mut session = Session::new(&gm_threshold_source(), script([]));
    for (level, free) in [(1, false), (2, true), (1, true), (2, false)] {
        session.front().input.world.gm_level = level;
        line(&mut session, "/camera");
        assert_eq!(session.front().world_controls().unwrap().camera.is_free(), free);
    }
}

#[test]
fn t_inp_123_free_factor_needs_the_free_camera_and_gm_commands_need_level_one() {
    let mut session = Session::new(&gm_threshold_source(), script([]));
    let movement = |session: &Session| {
        session
            .host
            .front
            .world_controls()
            .unwrap()
            .camera
            .factors()
            .movement
    };
    session.front().input.world.gm_level = 2;
    line(&mut session, "/factor 7");
    assert_eq!(movement(&session), 1.0);
    line(&mut session, "/camera");

    // Below the threshold the free camera stays off, so free_factor does nothing (INP-123). The `gm` and
    // `gm_template` rows and the unmatched-line fallback need only GM level 1 (HUD-117, HUD-118).
    session.front().input.world.gm_level = 1;
    line(&mut session, "/factor 7");
    assert_eq!(movement(&session), 1.0);
    line(&mut session, "/raw fixture");
    line(&mut session, "/staff fixture");
    line(&mut session, "/tele fixture");
    let level_one = sent(&session);

    session.front().input.world.gm_level = 0;
    line(&mut session, "/raw fixture");
    line(&mut session, "/staff fixture");
    line(&mut session, "/tele fixture");
    assert_eq!(sent(&session), level_one, "GM level 0 sends no GM command");

    session.front().input.world.gm_level = 2;
    line(&mut session, "/factor 7");
    assert_eq!(movement(&session), 7.0);
    assert_eq!(
        level_one,
        [
            ClientMessage::GmCommand {
                line: "raw fixture".into()
            },
            ClientMessage::GmCommand {
                line: "staff fixture".into()
            },
            ClientMessage::GmCommand {
                line: "go fixture".into()
            },
        ]
    );
}

// T-HUD-10 and Q-370 B: a spawned NPC shouts without a camera and stops on death.
#[test]
fn t_hud_10_npc_shouts_follow_spawn_and_life() {
    let mut source = source("npc_shout.interval = 0.15");
    let tables = engine::engine_tables().unwrap();
    let mut templates = TableBuilder::new(tables.get("npc_templates").unwrap());
    templates.push_row(
        RowInput::new(())
            .with("id", 99u32)
            .with("type", 7u8)
            .with("name", "npc.fixture.guide")
            .with("title", "hud.fixture.alias"),
    );
    let mut shouts = TableBuilder::new(tables.get("npc_shouts").unwrap());
    shouts.push_row(
        RowInput::new(())
            .with("type", 7u32)
            .with("text", "hud.fixture.hidden"),
    );
    source.insert(
        "tables/npc_templates.cstbl",
        templates.finish(&NoResolver).unwrap().bytes(),
    );
    source.insert(
        "tables/npc_shouts.cstbl",
        shouts.finish(&NoResolver).unwrap().bytes(),
    );

    let source = source.with("strings/en/npc.toml", "'npc.fixture.guide' = 'Guide'");
    let npc = ServerMessage::EntitySpawn {
        id: OTHER,
        kind: EntityKind::Npc,
        template: 99,
        name: String::new(),
        position: [200.0, 0.0, 200.0],
        heading: 0.0,
        nation: 0,
        level: 1,
        hp_pct: 100,
        state: 0,
        appearance: vec![],
        equipment: vec![],
        zone_object: None,
        form: None,
        player: None,
        wear: None,
        social: None,
        standing: None,
        companion: None,
        reach_radius: None,
        arrival: None,
        npc_type: None,
    };
    let mut session = Session::new(
        &source,
        script([
            npc,
            ServerMessage::Death {
                id: OTHER,
                killer: Some(OWN),
            },
        ]),
    );
    trigger(&mut session, 0);
    assert_eq!(
        log(&session, false),
        [Line {
            text: "Guide Hidden channel".into(),
            colour: 0xff00ff00
        }]
    );
    session.advance(4);
    assert!(log(&session, false).len() > 1);
    trigger(&mut session, 1);
    let count = log(&session, false).len();
    session.advance(5);
    assert_eq!(log(&session, false).len(), count);
}

/// Binds F12 to the command list and gives it category and command lists and an argument prompt.
fn command_list_layouts(source: &mut MemorySource) {
    let mut bindings = source.read(BINDINGS_FILE, 32 * 1024).unwrap();
    bindings.extend_from_slice(b"\n[[bind]]\naction='window:command_list'\nkeys=['F12']\n");
    source.insert(BINDINGS_FILE, bindings);
    let read = |name: &str| layout::read(&source.read(name, 128 * 1024).unwrap()).unwrap();
    let chat = read("ui/hud/chat.cslayout");
    let asset = "ui/hud/command_list.cslayout";
    let mut layout = read(asset);
    layout.root.rect = [240, 100, 540, 250];
    let mut list = chat.root.find_child("text0").unwrap().clone();
    let NodeKind::Text(text) = list.kind else {
        panic!("fixture output is a text")
    };
    list.kind = NodeKind::List {
        font: text.font,
        row_colour: u32::MAX,
    };
    list.id = "list_categories".into();
    list.rect = [240, 100, 380, 220];
    let mut commands = list.clone();
    commands.id = "list_commands".into();
    commands.rect = [390, 100, 540, 220];
    layout.root.children = vec![list, commands];
    let prompt_asset = "ui/hud/command_prompt.cslayout";
    let mut prompt = read(prompt_asset);
    prompt.root.rect = [480, 260, 740, 370];
    let mut entry = chat.root.find_child("edit0").unwrap().clone();
    entry.id = "edit_arg".into();
    entry.rect = [490, 300, 730, 324];
    let hud = read("ui/hud/hp_bar.cslayout");
    let mut label = hud.root.find_child("Text_MSP").unwrap().clone();
    label.id = "txt_command".into();
    label.rect = [490, 270, 730, 294];
    prompt.root.children = vec![label, entry];
    source.insert(asset, layout::write(&layout).unwrap());
    source.insert(prompt_asset, layout::write(&prompt).unwrap());
}

#[test]
fn t_hud_12_command_categories_filter_rows_without_filtering_typed_commands() {
    let mut source = source(
        r#"
        cmd.categories = [{text='hud.fixture.say'}, {text='hud.fixture.hidden'}]
        cmd.list = [
            {word='hud.fixture.local', action='emote', arg=71},
            {word='hud.fixture.camera', action='emote', arg=74, prompt='always'},
            {word='hud.fixture.multi', action='emote', arg=72, category=1, listed=false},
            {word='hud.fixture.unlisted', action='emote', arg=73, category=15},
        ]
    "#,
    );
    command_list_layouts(&mut source);

    let mut session = Session::new(&source, WorldScript::new(OWN));
    session.key(KeyCode::F12);
    let rows = |session: &Session, id| {
        let ControlState::List(list) = &session.node("command_list", &[id]).control else {
            panic!("fixture command control is a list")
        };
        (
            list.rows().iter().map(|row| row.text.clone()).collect::<Vec<_>>(),
            list.selected(),
        )
    };
    assert_eq!(
        rows(&session, "list_categories"),
        (vec!["Say".into(), "Hidden channel".into()], Some(0))
    );
    assert_eq!(
        rows(&session, "list_commands"),
        (vec!["first".into(), "camera".into()], Some(0))
    );
    enter(&mut session);
    assert!(sent(&session).contains(&ClientMessage::Emote { action: 71 }));
    key(&mut session, KeyCode::Tab, NamedKey::Tab);
    key(&mut session, KeyCode::ArrowDown, NamedKey::ArrowDown);
    enter(&mut session);
    assert!(session.window("command_prompt").visible());
    assert_eq!(
        session.node("command_prompt", &["txt_command"]).text.as_deref(),
        Some("/camera")
    );
    enter(&mut session);
    assert!(!sent(&session).contains(&ClientMessage::Emote { action: 74 }));
    input(&mut session, TextEvent::Chars("argument".into()));
    enter(&mut session);
    assert!(sent(&session).contains(&ClientMessage::Emote { action: 74 }));
    assert_eq!(
        session.node("command_prompt", &["edit_arg"]).text.as_deref(),
        Some("")
    );
    assert!(session.window("command_prompt").visible());
    key(&mut session, KeyCode::Escape, NamedKey::Escape);
    key(&mut session, KeyCode::Tab, NamedKey::Tab);
    key(&mut session, KeyCode::ArrowDown, NamedKey::ArrowDown);
    assert_eq!(rows(&session, "list_categories").1, Some(1));
    assert_eq!(rows(&session, "list_commands"), (vec![], None));
    let before = sent(&session).len();
    enter(&mut session);
    assert_eq!(sent(&session).len(), before);
    key(&mut session, KeyCode::Escape, NamedKey::Escape);
    assert!(!session.window("command_list").visible());
    line(&mut session, "/staff");
    assert!(sent(&session).contains(&ClientMessage::Emote { action: 73 }));
    // HLP-040: showing the list again keeps the category selected last time.
    session.key(KeyCode::F12);
    assert!(session.window("command_list").visible());
    assert_eq!(rows(&session, "list_categories").1, Some(1));
}

#[test]
fn t_hud_14_server_notice_replaces_event_and_clears_on_empty_reply() {
    let mut source = source("notice.tips=['hud.fixture.say']");
    let read = |name: &str| layout::read(&source.read(name, 128 * 1024).unwrap()).unwrap();
    let hud = read("ui/hud/hp_bar.cslayout");
    let asset = "ui/hud/notice.cslayout";
    let mut notice = read(asset);
    notice.root.rect = [200, 100, 450, 320];
    let label = hud.root.find_child("Text_MSP").unwrap();
    notice.root.children = ["txt_notice", "txt_event_heading", "txt_event", "txt_tip"]
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let mut node = label.clone();
            node.id = id.into();
            let top = 100 + index as i32 * 50;
            node.rect = [200, top, 440, top + 48];
            node
        })
        .collect();
    source.insert(asset, layout::write(&notice).unwrap());
    let mut session = Session::new(
        &source,
        script([
            ServerMessage::NoticeLines {
                lines: vec!["Line".into(), "#Event".into()],
            },
            ServerMessage::NoticeLines {
                lines: vec!["Other".into()],
            },
            ServerMessage::NoticeLines { lines: vec![] },
        ]),
    );
    trigger(&mut session, 0);
    assert!(session.window("notice").visible());
    assert_eq!(
        session.node("notice", &["txt_event"]).text.as_deref(),
        Some(" Event")
    );
    assert!(session.node("notice", &["txt_tip"]).hidden);
    trigger(&mut session, 1);
    assert_eq!(session.node("notice", &["txt_tip"]).text.as_deref(), Some("Say"));
    assert_eq!(session.node("notice", &["txt_event"]).text.as_deref(), Some(""));
    trigger(&mut session, 2);
    assert!(!session.window("notice").visible());
    assert_eq!(session.node("notice", &["txt_tip"]).text.as_deref(), Some(""));
}

// T-HUD-22 (HUD-141): the notice window sits at the top right (x = viewport width - window width, y
// `hud.notice.y`); without event lines it shows `hud.notice.tip_heading` and a tip; Escape slides it out.
#[test]
fn t_hud_22_server_notice_sits_top_right_heads_its_tip_and_escape_or_enter_closes_it() {
    let mut source = source("notice.tips=['hud.fixture.say']\nnotice.y=10");
    let read = |name: &str| layout::read(&source.read(name, 128 * 1024).unwrap()).unwrap();
    let hud = read("ui/hud/hp_bar.cslayout");
    let asset = "ui/hud/notice.cslayout";
    let mut notice = read(asset);
    notice.root.rect = [200, 100, 450, 320];
    let label = hud.root.find_child("Text_MSP").unwrap();
    notice.root.children = ["txt_notice", "txt_event_heading", "txt_event", "txt_tip"]
        .into_iter()
        .enumerate()
        .map(|(index, id)| {
            let mut node = label.clone();
            node.id = id.into();
            let top = 100 + index as i32 * 50;
            node.rect = [200, top, 440, top + 48];
            node
        })
        .collect();
    source.insert(asset, layout::write(&notice).unwrap());
    let strings = String::from_utf8(source.read("strings/en/hud.toml", 128 * 1024).unwrap()).unwrap();
    let heading = "\"hud.notice.tip_heading\" = \"\"";
    assert!(strings.contains(heading));
    source.insert(
        "strings/en/hud.toml",
        strings.replace(heading, "\"hud.notice.tip_heading\" = \"Tips\""),
    );
    let mut session = Session::new(
        &source,
        script([
            ServerMessage::NoticeLines {
                lines: vec!["Line".into()],
            },
            ServerMessage::NoticeLines {
                lines: vec!["Again".into()],
            },
        ]),
    );
    trigger(&mut session, 0);
    assert!(session.window("notice").visible());
    let [left, top, right, _] = session.window("notice").rect();
    let width = session.front().ui.windows.viewport()[0] as i32;
    let scale = session.front().ui.windows.scale().factor();
    assert_eq!(
        [left, top],
        [width - (right - left), (10.0 * scale).round() as i32]
    );
    assert_eq!(
        session.node("notice", &["txt_event_heading"]).text.as_deref(),
        Some("Tips")
    );
    assert_eq!(session.node("notice", &["txt_tip"]).text.as_deref(), Some("Say"));
    assert!(session.node("notice", &["txt_event"]).hidden);
    session.advance(20);
    session.key(KeyCode::Escape);
    session.advance(20);
    assert!(!session.window("notice").visible(), "Escape");
    trigger(&mut session, 1);
    assert!(session.window("notice").visible());
    session.advance(20);
    session.key(KeyCode::Enter);
    session.advance(20);
    assert!(!session.window("notice").visible(), "Enter");
}

#[test]
fn hlp_051_server_notice_wraps_drops_leading_spaces_and_scrolls_by_line() {
    use cs_ui::text::TextMetrics;
    let mut source = source("");
    let read = |name: &str| layout::read(&source.read(name, 128 * 1024).unwrap()).unwrap();
    let hud = read("ui/hud/hp_bar.cslayout");
    let asset = "ui/hud/notice.cslayout";
    let mut notice = read(asset);
    notice.root.rect = [200, 100, 450, 320];
    let mut text = hud.root.find_child("Text_MSP").unwrap().clone();
    text.id = "txt_notice".into();
    text.rect = [200, 100, 290, 150];
    notice.root.children = vec![text];
    source.insert(asset, layout::write(&notice).unwrap());
    let words = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
    let mut session = Session::new(
        &source,
        script([
            ServerMessage::NoticeLines {
                lines: vec![words.into(), " mu nu|xi".into()],
            },
            ServerMessage::NoticeLines {
                lines: vec![words.into(), " mu nu|xi".into()],
            },
        ]),
    );
    trigger(&mut session, 0);
    assert!(session.window("notice").visible());
    let shown = |session: &Session| -> Vec<String> {
        let node = session.node("notice", &["txt_notice"]);
        node.text
            .as_deref()
            .unwrap_or_default()
            .split('\n')
            .map(str::to_owned)
            .collect()
    };
    // Rows: one every font height + `hud.notice.line_gap` (5) px from the area's top.
    let (font, [l, t, r, b]) = {
        let node = session.node("notice", &["txt_notice"]);
        let NodeKind::Text(spec) = &node.kind else {
            panic!("txt_notice is a text")
        };
        (spec.font.clone(), node.rect)
    };
    let metrics = session.front().controls.text_metrics().measure(&font, 1.0, " ");
    let pitch = metrics.line_height.max(font.size) + 5.0;
    let rows = ((b - t) as f32 + 5.0).div_euclid(pitch) as usize;
    assert!(rows >= 1);
    let first = shown(&session);
    assert_eq!(first.len(), rows);
    let key = |session: &mut Session, key: NamedKey, code: KeyCode| {
        for state in [ButtonState::Pressed, ButtonState::Released] {
            session.front().queue_input(InputEvent::Key(KeyEvent {
                physical: PhysicalKey::Code(code),
                logical: LogicalKey::Named(key),
                location: Default::default(),
                state,
                repeat: false,
                synthetic: false,
            }));
            session.advance(1);
        }
    };
    // Down moves one line until the last rows show; collect every wrapped line on the way.
    let mut lines = vec![first[0].clone()];
    let mut view = first.clone();
    for _ in 0..30 {
        key(&mut session, NamedKey::ArrowDown, KeyCode::ArrowDown);
        let next = shown(&session);
        if next == view {
            break;
        }
        assert_eq!(next[..rows - 1], view[1..], "one line per press");
        lines.push(next[0].clone());
        view = next;
    }
    lines.extend(view.into_iter().skip(1));
    assert!(
        lines.len() > rows,
        "the notice wraps past the visible rows: {lines:?}"
    );
    // Joined, wrapped to the width (each line fits), `|` ends a line and a leading space is dropped.
    let mut metrics = |text: &str| {
        session
            .front()
            .controls
            .text_metrics()
            .measure(&font, 1.0, text)
            .width
    };
    for line in &lines {
        assert!(!line.starts_with(' ') && !line.is_empty(), "{lines:?}");
        assert!(metrics(line) <= (r - l) as f32, "{line:?} fits");
    }
    assert_eq!(lines.last().unwrap(), "xi");
    assert_eq!(lines.join(" "), format!("{words} mu nu xi"));
    // Up and the wheel move one line back.
    key(&mut session, NamedKey::ArrowUp, KeyCode::ArrowUp);
    assert_eq!(shown(&session)[0], lines[lines.len() - rows - 1]);
    session.front().queue_input(InputEvent::Wheel(WheelSteps {
        x: 0.0,
        y: 1.0,
        source: WheelSource::Lines,
    }));
    session.advance(1);
    assert_eq!(shown(&session)[0], lines[lines.len() - rows - 2]);
    // Each `NoticeLines` starts again at the first line.
    trigger(&mut session, 1);
    assert_eq!(shown(&session), first);
}

#[test]
fn zon_061_chat_areas_print_information_lines_in_their_colour() {
    use cs_formats::zone::{Area, AreaAction, AreaShape, Rect};
    let system = r#"{ name = "system", route = "info", word_filter = false }"#;
    let chat = CHAT.replace(
        system,
        r#"{ name = "system", route = "info", word_filter = false, colour = 4282404960 }"#,
    );
    let source = chat_source(&chat, "").with(
        "strings/en/area.toml",
        "'area.fixture.yard' = 'Entered the yard'\n\
         'area.fixture.gate' = 'Entered <b>the</b> <c=#FF0000>gate</c><odd>'",
    );
    let mut session = Session::new(&source, script([]));
    let area = |code, centre: f32, colour, text: &str| Area {
        shape: AreaShape::Rectangle(Rect {
            min: [centre - 1.0; 2],
            max: [centre + 1.0; 2],
        }),
        action: AreaAction::Chat,
        code,
        colour,
        timing: [0.0; 3],
        keep_effect: false,
        text: text.into(),
    };
    let mut zone = test_zone();
    zone.areas = vec![
        area(1, 0.0, 0, "area.fixture.yard"),
        area(
            2,
            10.0,
            u32::from_le_bytes([0x12, 0x34, 0x56, 0xff]),
            "area.fixture.gate",
        ),
    ];
    let before = log(&session, true).len();
    // The default colour is the `system` channel's.
    session.front().update_hud_zone(14, &zone, [0.0; 3]);
    let yard = Line {
        text: "Entered the yard".into(),
        colour: 0xff405060,
    };
    assert_eq!(&log(&session, true)[before..], std::slice::from_ref(&yard));
    // Staying inside fires nothing more.
    session.front().update_hud_zone(14, &zone, [0.5, 0.0, 0.5]);
    assert_eq!(&log(&session, true)[before..], std::slice::from_ref(&yard));
    // An area's own RGBA colour is used as is, and the chat line drops the text's tags, known or not
    // (Q-1571).
    session.front().update_hud_zone(14, &zone, [10.0, 0.0, 10.0]);
    assert_eq!(
        log(&session, true)[before..],
        [
            yard,
            Line {
                text: "Entered the gate".into(),
                colour: 0xff123456,
            }
        ]
    );
    assert!(log(&session, false).is_empty());
}

// SET-025: view cycling writes `interface.chat_view` and the `hud.names` action toggles `interface.names`;
// while `interface.chat_enabled` is false the window is hidden, its view action does nothing and lines still
// reach its scrollback; enabling it shows the window in the stored view.
#[test]
fn set_025_disabled_chat_hides_ignores_views_and_keeps_receiving() {
    use toml::Value;
    let mut session = Session::new(
        &source(""),
        script([received(ChatChannel::Say, None, "Remote", "Hello", 1, false)]),
    );
    let view = |session: &Session| session.host.front.current_setting("interface.chat_view").cloned();
    let state = |session: &Session| {
        (
            session.window("chat").visible(),
            session.node("chat", &["edit0"]).hidden,
            session.node("chat", &["text0"]).hidden,
        )
    };
    let names = |session: &Session| session.host.front.current_setting("interface.names").cloned();
    assert_eq!(names(&session), Some(Value::Boolean(true)));
    session.key(KeyCode::KeyN);
    assert_eq!(names(&session), Some(Value::Boolean(false)));
    session.key(KeyCode::KeyN);
    assert_eq!(names(&session), Some(Value::Boolean(true)));

    let first = state(&session);
    assert!(first.0);
    session.key(KeyCode::KeyV);
    assert_eq!(view(&session), Some(Value::Integer(1)));
    session.key(KeyCode::KeyV);
    assert_eq!(view(&session), Some(Value::Integer(2)));
    let output_only = state(&session);
    assert_ne!(output_only, first);

    session
        .front()
        .settings_store()
        .commit("interface.chat_enabled", Value::Boolean(false))
        .unwrap();
    session.advance(1);
    assert!(!session.window("chat").visible());
    session.key(KeyCode::KeyV);
    assert_eq!(view(&session), Some(Value::Integer(2)));
    assert!(!session.window("chat").visible());
    trigger(&mut session, 0);
    assert!(log(&session, false).last().unwrap().text.ends_with("Hello"));

    session
        .front()
        .settings_store()
        .commit("interface.chat_view", Value::Integer(0))
        .unwrap();
    session.advance(1);
    assert!(!session.window("chat").visible());
    session
        .front()
        .settings_store()
        .commit("interface.chat_enabled", Value::Boolean(true))
        .unwrap();
    session.advance(1);
    assert_eq!(state(&session), first);
}

// SET-026: committing `social.block_whispers` sends `WhisperBlock` and turns the whisper filter off, so the
// filter toggle then unblocks and writes the setting back.
#[test]
fn set_026_block_setting_and_whisper_filter_are_one_value() {
    use toml::Value;
    let mut session = Session::new(&source(""), script([]));
    let blocks = |session: &Session| {
        sent(session)
            .into_iter()
            .filter(|message| matches!(message, ClientMessage::WhisperBlock { .. }))
            .collect::<Vec<_>>()
    };
    assert!(blocks(&session).is_empty());
    session
        .front()
        .settings_store()
        .commit("social.block_whispers", Value::Boolean(true))
        .unwrap();
    session.advance(1);
    assert_eq!(blocks(&session), [ClientMessage::WhisperBlock { blocked: true }]);
    session.advance(1);
    assert_eq!(blocks(&session).len(), 1);

    session.button("chat", &["btn_filter"]);
    session.button("chat", &["base_filter", "show_whisper"]);
    assert_eq!(
        blocks(&session),
        [
            ClientMessage::WhisperBlock { blocked: true },
            ClientMessage::WhisperBlock { blocked: false }
        ]
    );
    // The setting is committed in the click's frame and read from the next.
    session.advance(1);
    assert_eq!(blocks(&session).len(), 2);
    assert_eq!(
        session.host.front.current_setting("social.block_whispers"),
        Some(&Value::Boolean(false))
    );
}

// T-HUD-22 (HUD-119): the command list shows the categories and the `listed` entries of the chosen category in
// `hud.cmd.category_colour` and `hud.cmd.entry_colour`, each row with its formatted `tooltip`, and both lists show
// tooltips in `hud.cmd.tooltip_colour`.
#[test]
fn t_hud_22_command_list_rows_take_their_colours_and_tooltips() {
    let mut source = source(
        r#"
        cmd.categories = [{text='hud.fixture.say', tooltip='hud.fixture.alias'}, {text='hud.fixture.hidden'}]
        cmd.list = [
            {word='hud.fixture.local', action='emote', arg=71, tooltip='hud.fixture.command_tip'},
            {word='hud.fixture.camera', action='emote', arg=74},
            {word='hud.fixture.multi', action='emote', arg=72, listed=false},
        ]
    "#,
    );
    let strings = String::from_utf8(source.read("strings/en/hud.toml", 128 * 1024).unwrap()).unwrap();
    let heading = "\"hud.notice.tip_heading\" = \"\"";
    assert!(strings.contains(heading));
    source.insert(
        "strings/en/hud.toml",
        strings.replace(
            heading,
            &format!("{heading}\n\"hud.fixture.command_tip\" = \"Runs {{word}}\""),
        ),
    );
    command_list_layouts(&mut source);
    let mut session = Session::new(&source, WorldScript::new(OWN));
    session.key(KeyCode::F12);
    let rows = |session: &Session, id| {
        let node = session.node("command_list", &[id]);
        let ControlState::List(list) = &node.control else {
            panic!("fixture command control is a list")
        };
        let rows = list
            .rows()
            .iter()
            .map(|row| (row.text.clone(), row.colour, row.tooltip.clone()))
            .collect::<Vec<_>>();
        (rows, node.tooltip_colour)
    };
    let tip = |value: &str| Some(layout::TextValue::Literal(value.into()));
    assert_eq!(
        rows(&session, "list_categories"),
        (
            vec![
                ("Say".into(), 0xffff_ff00, tip("Stranger")),
                ("Hidden channel".into(), 0xffff_ff00, None),
            ],
            Some(0xff80_ff80)
        )
    );
    assert_eq!(
        rows(&session, "list_commands"),
        (
            vec![
                ("first".into(), 0xffc6_c6fb, tip("Runs first")),
                ("camera".into(), 0xffc6_c6fb, None),
            ],
            Some(0xff80_ff80)
        )
    );
}
