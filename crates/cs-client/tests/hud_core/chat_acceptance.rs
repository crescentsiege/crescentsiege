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

/// HUD-114 with HUD-100's `requires`: for a character in no party, clan or alliance, every channel's filter toggle starts
/// ticked (`shown`), and a click unticks it and the next ticks it again. The party channel's toggle works as the clan
/// channel's does; only sending in it waits for a party (HUD-115).
#[test]
fn t_hud_11_every_filter_toggle_starts_ticked_and_toggles_without_party_clan_or_alliance() {
    const TOGGLES: [(&str, &str); 6] = [
        ("say", "show_say"),
        ("shout", "show_shout"),
        ("whisper", "show_whisper"),
        ("party", "show_party"),
        ("clan", "show_clan"),
        ("alliance", "show_alliance"),
    ];
    let chat = r##"
chat.channels = [
    { name = "say", receive = ["say"], send = "say", button = "say", filter_toggle = "show_say" },
    { name = "shout", receive = ["shout"], send = "shout", prefix = "!", button = "shout", filter_toggle = "show_shout" },
    { name = "whisper", receive = ["whisper"], send = "whisper", prefix = "@", route = "whisper", button = "whisper", filter_toggle = "show_whisper" },
    { name = "party", receive = ["party"], send = "party", prefix = "%", filter_toggle = "show_party", colour = 4278255615, requires = "party" },
    { name = "clan", receive = ["clan"], send = "clan", prefix = "#", filter_toggle = "show_clan", colour = 4294901760, requires = "own_clan" },
    { name = "alliance", receive = ["alliance"], send = "alliance", prefix = "&", filter_toggle = "show_alliance", requires = "allied_clan" },
    { name = "system", route = "info", word_filter = false },
]
"##;
    let mut source = chat_source(chat, "");
    let asset = "ui/hud/chat.cslayout";
    let mut layout = layout::read(&source.read(asset, 128 * 1024).unwrap()).unwrap();
    let filters = layout
        .root
        .children
        .iter_mut()
        .find(|node| node.id == "base_filter")
        .unwrap();
    filters.rect = [0, 15, 240, 31];
    let template = filters
        .children
        .iter()
        .find(|node| node.id == "show_shout")
        .unwrap()
        .clone();
    filters.children.retain(|node| !node.id.starts_with("show_"));
    for (i, (_, id)) in TOGGLES.iter().enumerate() {
        let x = i as i32 * 36;
        let mut node = template.clone();
        node.id = (*id).into();
        node.rect = [x, 0, x + 30, 14];
        filters.children.push(node);
    }
    source.insert(asset, layout::write(&layout).unwrap());

    let mut session = Session::new(&source, script([]));
    let ticked = |session: &Session, toggle: &str| {
        let ControlState::Button(state) = &session.node("chat", &["base_filter", toggle]).control else {
            panic!("{toggle} is not a button")
        };
        state.checked()
    };
    session.button("chat", &["btn_filter"]);
    assert!(
        session
            .window("chat")
            .tree
            .is_visible(session.window("chat").tree.find(["base_filter"]).unwrap())
    );
    for (channel, toggle) in TOGGLES {
        assert!(ticked(&session, toggle), "{channel} starts ticked");
    }
    for (channel, toggle) in TOGGLES {
        session.button("chat", &["base_filter", toggle]);
        assert!(!ticked(&session, toggle), "a click unticks {channel}");
        for (other, other_toggle) in TOGGLES.iter().filter(|(name, _)| *name != channel) {
            assert!(
                ticked(&session, other_toggle),
                "unticking {channel} leaves {other} ticked"
            );
        }
        session.button("chat", &["base_filter", toggle]);
        assert!(ticked(&session, toggle), "the next click ticks {channel} again");
    }
    // `requires` still limits sending: with its box ticked the party channel sends nothing outside a party.
    line(&mut session, "%anyone there");
    assert!(
        !sent(&session).iter().any(|message| matches!(
            message,
            ClientMessage::ChatSend {
                channel: ChatChannel::Party,
                ..
            }
        )),
        "a party line is not sent outside a party"
    );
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

/// [source] with each window's drag area the top 15 px of its root, in the root's own (layout) coordinates.
fn strip_source(extra: &str) -> MemorySource {
    let mut source = source(extra);
    for name in ["chat", "info_box"] {
        let asset = format!("ui/hud/{name}.cslayout");
        let mut window = layout::read(&source.read(&asset, 128 * 1024).unwrap()).unwrap();
        let [l, t, r, _] = window.root.rect;
        window.root.drag = Some([l, t, r, t + 15]);
        source.insert(asset, layout::write(&window).unwrap());
    }
    source
}

// HUD-108 (Q-2283): the layout's drag area (the top strip, between the buttons) moves the chat window with and
// without drag handles, in views 0 and 1 but not in 2 (only the output takes the mouse) or 3 (only `btn_option`),
// before and after a resize, which keeps the strip's size and its place from the bottom-left corner. The move snaps
// and takes the docked info box with it, the lock stops it, and a press over a `pass_through` control does not
// start it.
#[test]
fn t_hud_11_drag_area_moves_beside_handles_in_framed_views_and_after_a_resize() {
    let grip = |session: &Session, [x, y]: [i32; 2]| {
        let [l, t, _, _] = session.window("chat").rect();
        [l + x, t + y]
    };
    // Presses at `from` (after the cursor reaches it) and moves by `[dx, dy]`.
    let pull_by = |session: &mut Session, from: [i32; 2], [dx, dy]: [i32; 2]| {
        let [x, y] = from.map(f64::from);
        session
            .front()
            .queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
        session.advance(1);
        session.drag(from, [from[0] + dx, from[1] + dy]);
        session.advance(1);
    };
    // Moves 10 px right and 10 px up from `from`.
    let pull = |session: &mut Session, from: [i32; 2]| pull_by(session, from, [10, -10]);
    let put = |session: &mut Session, role, point| {
        let ui = &mut session.front().ui.windows;
        ui.move_to(ui.named_window(role).unwrap(), point);
    };
    let set_view = |session: &mut Session, view: i64| {
        session
            .front()
            .settings_store()
            .commit("interface.chat_view", toml::Value::Integer(view))
            .unwrap();
        session.advance(1);
    };
    for handles in [false, true] {
        let mut values =
            "chat.hit = ['', '', 'text0', 'btn_option']\nchat.snap = 10\ninfo.dock = 10\n".to_owned();
        if handles {
            values += "chat.drag_handles = [{ control = \"say\", views = [0, 1] }]\n";
        }
        let mut session = Session::new(&strip_source(&values), script([]));
        // The info box starts where the chat window is put; it goes out of the way.
        put(&mut session, "info_box", [520, 420]);
        put(&mut session, "chat", [100, 150]);
        for resized in [false, true] {
            let strip = if resized { [22, 27] } else { [22, 7] };
            for view in 0..4 {
                set_view(&mut session, view);
                let before = session.window("chat").rect();
                let from = grip(&session, strip);
                pull(&mut session, from);
                let [l, t, r, b] = before;
                let expected = if view < 2 {
                    [l + 10, t - 10, r + 10, b - 10]
                } else {
                    before
                };
                assert_eq!(
                    session.window("chat").rect(),
                    expected,
                    "handles {handles}, resized {resized}, view {view}"
                );
            }
            set_view(&mut session, 0);
            if !resized {
                // The handle grows the window 20 px up and 25 px right: the strip moves 20 px down with the
                // controls, keeping its size, so its old place and the new width beside it move nothing.
                let [l, t, r, b] = session.node("chat", &["img_sizechange"]).rect;
                let at = [(l + r) / 2, (t + b) / 2];
                session.drag(at, [at[0] + 25, at[1] - 20]);
                session.advance(1);
                let before = session.window("chat").rect();
                assert_eq!(before[3] - before[1], 130, "the resize grew the window");
                for point in [[22, 7], [241, 27]] {
                    let from = grip(&session, point);
                    pull(&mut session, from);
                    assert_eq!(
                        session.window("chat").rect(),
                        before,
                        "handles {handles}: {point:?} is off the strip after the resize"
                    );
                }
            }
        }
        let strip = [22, 27];
        // Snapping and docking: the info box, dragged to 5 px from the chat window's right edge, docks there; a pull
        // that leaves the chat window 5 px from the screen's left edge snaps it there, and the info box follows.
        put(&mut session, "chat", [100, 150]);
        let chat = session.window("chat").rect();
        let [_, info_top, _, info_bottom] = session.window("info_box").rect();
        put(
            &mut session,
            "info_box",
            [chat[2] + 25, chat[3] - (info_bottom - info_top)],
        );
        let [l, t, _, _] = session.window("info_box").rect();
        pull_by(&mut session, [l + 22, t + 7], [-20, -2]);
        let info = session.window("info_box").rect();
        assert_eq!(
            [info[0], info[3]],
            [chat[2], chat[3]],
            "handles {handles}: the info box docks"
        );
        let from = grip(&session, strip);
        pull_by(&mut session, from, [-95, 20]);
        let chat = session.window("chat").rect();
        let info = session.window("info_box").rect();
        assert_eq!(chat[0], 0, "handles {handles}: the pull snaps");
        assert_eq!(
            [info[0], info[3]],
            [chat[2], chat[3]],
            "handles {handles}: the info box follows"
        );
        // The lock stops the move.
        session.button("chat", &["btn_chat_lock"]);
        let before = session.window("chat").rect();
        let from = grip(&session, strip);
        pull(&mut session, from);
        assert_eq!(session.window("chat").rect(), before, "handles {handles}: locked");
    }

    // A press on the strip over a `pass_through` control is the world's.
    let mut session = Session::new(
        &strip_source("chat.drag_handles = [{ control = \"say\" }]\nchat.pass_through = ['base_chat']"),
        script([]),
    );
    put(&mut session, "info_box", [520, 420]);
    put(&mut session, "chat", [100, 150]);
    let before = session.window("chat").rect();
    let from = grip(&session, [22, 7]);
    session.mouse(from, ButtonState::Pressed);
    assert!(session.front().input.frame.mouse.left.press);
    session.mouse(from, ButtonState::Released);
    pull(&mut session, from);
    assert_eq!(session.window("chat").rect(), before);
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

#[test]
fn t_inp_123_gm_template_sends_a_gm_line_with_other_word_counts_as_typed() {
    // Q-2579: a `tele {x} {z}` row bound to `tele` also carries the server's `tele <name>` and
    // `tele <zone> <x> <z>`; below GM level 1 none of them is sent.
    let source = source(
        r#"
cmd.list = [
    { word = "hud.fixture.gm", action = "gm_template", arg = "tele {x} {z}", gm_level = 1 },
]
"#,
    );
    let mut session = Session::new(&source, script([]));
    session.front().input.world.gm_level = 0;
    line(&mut session, "/tele Wanderer");
    line(&mut session, "/tele 10 481 1194");
    session.front().input.world.gm_level = 1;
    line(&mut session, "/tele 10 20");
    line(&mut session, "/tele Wanderer");
    line(&mut session, "/tele 10 481 1194");
    let gm = |line: &str| ClientMessage::GmCommand { line: line.into() };
    assert_eq!(
        sent(&session),
        [gm("tele 10 20"), gm("tele Wanderer"), gm("tele 10 481 1194")]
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
    // Rows: one every font height + `hud.notice.line_gap` (5) px from the area's top, each with its gap (Q-1790).
    let (font, [l, t, r, b]) = {
        let node = session.node("notice", &["txt_notice"]);
        let NodeKind::Text(spec) = &node.kind else {
            panic!("txt_notice is a text")
        };
        (spec.font.clone(), node.rect)
    };
    let metrics = session.front().controls.text_metrics().measure(&font, 1.0, " ");
    let pitch = metrics.line_height.max(font.size) + 5.0;
    let rows = ((b - t) as f32).div_euclid(pitch) as usize;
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

/// INP-031, HUD-006 (Q-2360, crescentsiege#160): with `hud.chat_view` bound to no key, its old key does nothing,
/// `btn_option` still switches the view, and a chord from the player's settings switches it as the key did.
#[test]
fn inp_031_view_switch_without_keys_keeps_its_button_and_takes_a_player_chord() {
    use toml::Value;
    let mut source = source("");
    let bindings = String::from_utf8(source.read(BINDINGS_FILE, 32 * 1024).unwrap()).unwrap();
    let unbound = bindings.replace(
        "action = \"hud.chat_view\"\nkeys = [\"KeyV\"]",
        "action = \"hud.chat_view\"\nkeys = []",
    );
    assert_ne!(unbound, bindings);
    source.insert(BINDINGS_FILE, unbound);
    let mut session = Session::new(&source, script([]));
    let view = |session: &Session| session.host.front.current_setting("interface.chat_view").cloned();
    assert_eq!(view(&session), Some(Value::Integer(0)));
    session.key(KeyCode::KeyV);
    assert_eq!(view(&session), Some(Value::Integer(0)));
    session.button("chat", &["btn_option"]);
    // The view changes on the click's release frame; the stored setting shows it from the next frame.
    session.advance(1);
    assert_eq!(view(&session), Some(Value::Integer(1)));

    let store = session.front().settings_store();
    let mut table = store
        .effective("input.bindings")
        .unwrap()
        .value
        .as_table()
        .unwrap()
        .clone();
    assert_eq!(table.get("hud.chat_view"), Some(&Value::Array(Vec::new())));
    table.insert(
        "hud.chat_view".into(),
        Value::Array(vec![Value::String("KeyV".into())]),
    );
    store.commit("input.bindings", Value::Table(table)).unwrap();
    session.advance(1);
    session.key(KeyCode::KeyV);
    assert_eq!(view(&session), Some(Value::Integer(2)));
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

/// `source` with `chat` and `info_box` anchored on the task bar as a converted registry places them: `chat` at the
/// bar's top-left, `info_box` at its top-right, both saving their position. Each root's drag area is its top strip.
fn task_bar_source() -> MemorySource {
    let mut source = source("");
    let mut registry =
        String::from_utf8(source.read(layout::registry::ASSET_ID, 128 * 1024).unwrap()).unwrap();
    for (name, edge) in [("chat", "top-left"), ("info_box", "top-right")] {
        let entry = format!("[{name}]\nlayout = \"ui/hud/{name}.cslayout\"\n");
        assert!(registry.contains(&entry), "{name} is registered");
        let placed = format!(
            "{entry}place = {{ anchor = {{ edge = '{edge}', after = 'task_bar' }} }}\nsave_position = true\n"
        );
        registry = registry.replace(&entry, &placed);
        let asset = format!("ui/hud/{name}.cslayout");
        let mut window = layout::read(&source.read(&asset, 128 * 1024).unwrap()).unwrap();
        let [l, t, r, _] = window.root.rect;
        window.root.drag = Some([l, t, r, t + 15]);
        source.insert(asset, layout::write(&window).unwrap());
    }
    source.insert(layout::registry::ASSET_ID, registry);
    source
}

fn task_bar_session(viewport: [u32; 2]) -> Session {
    let mut session = Session::at_world_sized(
        &task_bar_source(),
        script([]),
        "en",
        engine::profile_schema().unwrap(),
        CHARACTER,
        viewport,
    );
    session.advance(1);
    session
}

/// The defaults of #84: with the task bar stretched to the viewport width W, `chat`'s left edge is 0 and
/// `info_box`'s right edge is W, both with their bottom on the bar's top; their controls move with them.
fn assert_on_task_bar(session: &Session, [width, height]: [u32; 2]) {
    let [width, height] = [width, height].map(|value| value as i32);
    let bar = session.window("task_bar").rect();
    assert_eq!(
        [bar[0], bar[2], bar[3]],
        [0, width, height],
        "task bar at {width}x{height}"
    );
    let top = bar[1];
    let chat = session.window("chat").rect();
    let info = session.window("info_box").rect();
    assert_eq!([chat[0], chat[3]], [0, top], "chat at {width}x{height}: {chat:?}");
    assert_eq!(
        [info[2], info[3]],
        [width, top],
        "info box at {width}x{height}: {info:?}"
    );
    for (role, output, rect) in [("chat", "text0", chat), ("info_box", "text_message", info)] {
        let [l, t, r, b] = session.node(role, &[output]).rect;
        assert!(
            rect[0] <= l && r <= rect[2] && rect[1] <= t && b <= rect[3],
            "{role}'s {output} {:?} lies in its window {rect:?}",
            [l, t, r, b]
        );
    }
}

// #84 (HUD-031, HUD-120): entering the world at any size puts `chat` at the left edge and `info_box` at the right
// edge, both on the stretched task bar; a viewport change places them again on the re-stretched bar.
#[test]
fn hud_031_chat_and_info_box_default_to_the_stretched_task_bar_edges() {
    for (viewport, resized) in [
        ([1920, 1080], [1024, 768]),
        ([1280, 1024], [1920, 1080]),
        ([1024, 768], [1600, 900]),
    ] {
        let mut session = task_bar_session(viewport);
        assert_on_task_bar(&session, viewport);
        session.front().resize_ui(resized, UiScale::default());
        session.advance(1);
        assert_on_task_bar(&session, resized);
    }
}

// #84 (HUD-108, HUD-120): dragging `info_box` or `chat` by its drag area moves it and saves the position; a later
// viewport change keeps each saved position, clamped into the screen.
#[test]
fn hud_108_chat_and_info_box_drags_move_and_save_them_and_a_resize_keeps_them() {
    let mut session = task_bar_session([1920, 1080]);
    let mut moved = Vec::new();
    // Each grip is a point of the root's drag strip that no control covers.
    for (role, grip, delta) in [
        ("info_box", [-2, 7], [-400, -200]),
        ("chat", [22, 7], [300, -100]),
    ] {
        let [l, t, r, b] = session.window(role).rect();
        let from = [if grip[0] < 0 { r } else { l } + grip[0], t + grip[1]];
        // The cursor reaches the grip before the press, as a real pointer does.
        let [x, y] = from.map(f64::from);
        session
            .front()
            .queue_input(InputEvent::CursorMoved(CursorPosition { x, y }));
        session.advance(1);
        session.drag(from, [from[0] + delta[0], from[1] + delta[1]]);
        session.advance(1);
        let rect = [l + delta[0], t + delta[1], r + delta[0], b + delta[1]];
        assert_eq!(session.window(role).rect(), rect, "{role} follows the drag");
        let saved = session.front().current_setting("state.windows").unwrap().clone();
        assert_eq!(
            [&saved[role]["x"], &saved[role]["y"]].map(toml::Value::as_integer),
            [Some(i64::from(rect[0])), Some(i64::from(rect[1]))],
            "{role}'s position is saved"
        );
        moved.push(rect);
    }

    session.front().resize_ui([1280, 1024], UiScale::default());
    session.advance(1);
    let [info, chat] = [moved[0], moved[1]];
    let width = info[2] - info[0];
    assert_eq!(
        session.window("info_box").rect(),
        [1280 - width, info[1], 1280, info[3]],
        "the saved position is clamped into the screen"
    );
    assert_eq!(session.window("chat").rect(), chat);
}

// UIS-024 (Q-1778): the HUD shows its start-up windows silently in role order, each in front of those already
// shown, so the hotkey bar, shown after the chat window, draws over it where the two overlap.
#[test]
fn uis_024_hotkey_bar_starts_in_front_of_the_overlapping_chat_window() {
    let mut source = task_bar_source();
    let registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 128 * 1024).unwrap()).unwrap();
    let entry = "[hotkeys]\nlayout = \"ui/hud/hotkeys.cslayout\"\n";
    assert!(registry.contains(entry), "hotkeys is registered");
    let placed = format!("{entry}place = {{ anchor = {{ edge = 'top-left', after = 'task_bar' }} }}\n");
    source.insert(layout::registry::ASSET_ID, registry.replace(entry, &placed));
    let mut session = Session::at_world_sized(
        &source,
        script([]),
        "en",
        engine::profile_schema().unwrap(),
        CHARACTER,
        [1024, 768],
    );
    session.advance(1);
    let [chat, hotkeys] = ["chat", "hotkeys"].map(|role| session.window(role).rect());
    assert!(
        chat[0] < hotkeys[2] && hotkeys[0] < chat[2] && chat[1] < hotkeys[3] && hotkeys[1] < chat[3],
        "chat {chat:?} and hotkeys {hotkeys:?} overlap"
    );
    let ui = &session.front().ui.windows;
    let order: Vec<_> = ui.visible().map(|(_, window)| window.name()).collect();
    let place = |name| order.iter().position(|&shown| shown == name).unwrap();
    assert!(place("hotkeys") < place("chat"), "front to back: {order:?}");
    assert!(
        place("info_box") < place("chat") && place("hotkeys") < place("info_box"),
        "role order: {order:?}"
    );
}

/// Commits `rows` as the character's saved window rows and runs a frame, so the chat restores them.
fn save_rows(session: &mut Session, rows: &str) {
    session
        .front()
        .settings_store()
        .commit("state.windows", toml::Value::Table(rows.parse().unwrap()))
        .unwrap();
    session.advance(1);
}

fn window_size(session: &Session, role: &str) -> [i32; 2] {
    let [l, t, r, b] = session.window(role).rect();
    [r - l, b - t]
}

// UIS-026 (Q-1773): a saved position of exactly (0, 0) on the chat and message windows means the default place, so
// both stay on the stretched task bar (HUD-031), and still follow it when the viewport changes.
#[test]
fn uis_026_chat_and_info_box_saved_at_zero_take_their_default_place() {
    let viewport = [1920, 1080];
    let mut session = task_bar_session(viewport);
    let sizes = ["chat", "info_box"].map(|role| window_size(&session, role));
    save_rows(
        &mut session,
        "chat = { x = 0, y = 0 }\ninfo_box = { x = 0, y = 0 }",
    );
    assert_on_task_bar(&session, viewport);
    assert_eq!(
        ["chat", "info_box"].map(|role| window_size(&session, role)),
        sizes
    );
    session.front().resize_ui([1280, 1024], UiScale::default());
    session.advance(1);
    assert_on_task_bar(&session, [1280, 1024]);
}

// UIS-026 (Q-1773): the size saved in a (0, 0) row still applies; the window keeps the corner a resize keeps, so
// both stay on the task bar.
#[test]
fn uis_026_chat_and_info_box_saved_at_zero_keep_the_saved_size() {
    let viewport = [1920, 1080];
    let mut session = task_bar_session(viewport);
    let [chat, info] = ["chat", "info_box"].map(|role| window_size(&session, role));
    let [chat, info] = [chat, info].map(|[w, h]| [w + 40, h + 30]);
    save_rows(
        &mut session,
        &format!(
            "chat = {{ x = 0, y = 0, w = {}, h = {} }}\ninfo_box = {{ x = 0, y = 0, w = {}, h = {} }}",
            chat[0], chat[1], info[0], info[1]
        ),
    );
    assert_eq!(window_size(&session, "chat"), chat);
    assert_eq!(window_size(&session, "info_box"), info);
    assert_on_task_bar(&session, viewport);
}

// UIS-026 (Q-1773): only (0, 0) is the default place; a position with one zero axis is a real place, clamped into
// the screen, and a viewport change keeps it.
#[test]
fn uis_026_chat_and_info_box_keep_a_saved_place_with_one_zero_axis() {
    let mut session = task_bar_session([1920, 1080]);
    let [chat, info] = ["chat", "info_box"].map(|role| window_size(&session, role));
    save_rows(
        &mut session,
        "chat = { x = 0, y = 5 }\ninfo_box = { x = 5000, y = 0 }",
    );
    assert_eq!(session.window("chat").rect(), [0, 5, chat[0], 5 + chat[1]]);
    assert_eq!(
        session.window("info_box").rect(),
        [1920 - info[0], 0, 1920, info[1]],
        "x is clamped into the screen"
    );
    session.front().resize_ui([1280, 1024], UiScale::default());
    session.advance(1);
    assert_eq!(session.window("chat").rect(), [0, 5, chat[0], 5 + chat[1]]);
    assert_eq!(
        session.window("info_box").rect(),
        [1280 - info[0], 0, 1280, info[1]]
    );
}

// UIS-026 (Q-1773): every other window keeps a saved (0, 0) as a real place.
#[test]
fn uis_026_other_windows_keep_a_saved_zero_position() {
    // A centred window that saves its position, created only when it opens.
    let mut source = task_bar_source();
    let mut registry =
        String::from_utf8(source.read(layout::registry::ASSET_ID, 128 * 1024).unwrap()).unwrap();
    registry
        .push_str("\n[panel]\nlayout = \"ui/hud/status.cslayout\"\nplace = 'centre'\nsave_position = true\n");
    source.insert(layout::registry::ASSET_ID, registry);
    let mut session = Session::at_world_sized(
        &source,
        script([]),
        "en",
        engine::profile_schema().unwrap(),
        CHARACTER,
        [1920, 1080],
    );
    session.advance(1);
    save_rows(&mut session, "panel = { x = 0, y = 0 }");
    session.front().open_window("panel", false, false).unwrap();
    session.advance(1);
    assert_eq!(session.window("panel").rect(), [0, 0, 160, 140]);
}

// HUD-109 (Q-2401): with `hud.info.groups` and `hud.info.tabs` set, each information line belongs to the first group
// listing its string, else to `system`; the scrollback counts each group on its own, and the held tab shows its
// groups' lines only, the first tab (no groups) every line.
#[test]
fn hud_109_q2401_information_tabs_show_their_groups_each_with_its_own_scrollback() {
    // Lines stay unfaded through the test.
    assert!(CHAT.contains("chat.age = 0.4\n"));
    let mut source = chat_source(
        &CHAT.replace("chat.age = 0.4\n", "chat.age = 60\n"),
        "info.groups = [{ name = 'vitals', strings = ['hud.vitals.hp_lost', 'hud.vitals.hp_gained'] }]\n\
         info.tabs = [{ button = 'tab_all' }, { button = 'tab_hp', groups = ['vitals'] }, { button = 'tab_system', groups = ['system'] }]",
    );
    let asset = "ui/hud/info_box.cslayout";
    let mut window = layout::read(&source.read(asset, 128 * 1024).unwrap()).unwrap();
    let button = window.root.find_child("all").unwrap().clone();
    for (i, id) in ["tab_all", "tab_hp", "tab_system"].into_iter().enumerate() {
        let x = 30 + (i as i32) * 24;
        let mut tab = button.clone();
        tab.id = id.into();
        tab.rect = [x, 15, x + 20, 28];
        window.root.children.push(tab);
    }
    source.insert(asset, layout::write(&window).unwrap());
    // A start, then eight losses of 10 k HP and 5 k MP (k = 1 to 8): each prints an HP and an MP line.
    let mut script = reply(
        WorldScript::new(OWN),
        70,
        vec![stats(1000, 2000, 500, 1000, 0, None)],
    );
    let (mut hp, mut mp) = (1000, 500);
    for k in 1..=8u32 {
        hp -= 10 * k;
        mp -= 5 * k;
        script = reply(script, 70 + k as u16, vec![stats(hp, 2000, mp, 1000, 0, None)]);
    }
    let mut session = Session::new(&source, script);
    for action in 70..=78 {
        session.trigger(action);
    }
    let hp_lines: Vec<_> = (3..=8).map(|k| format!("-{} HP", 10 * k)).collect();
    let mp_lines: Vec<_> = (3..=8).map(|k| format!("-{} MP", 5 * k)).collect();
    // `chat.scrollback` is 6: six lines of each group stay, where one count would keep six in all.
    let kept: Vec<_> = log(&session, true).into_iter().map(|line| line.text).collect();
    let interleaved: Vec<_> = hp_lines
        .iter()
        .zip(&mp_lines)
        .flat_map(|(hp, mp)| [hp.clone(), mp.clone()])
        .collect();
    assert_eq!(kept, interleaved);
    let shown = |session: &Session| -> Vec<String> {
        rows(session, true).iter().map(|(text, _)| text.clone()).collect()
    };
    let checked = |session: &Session, id: &str| matches!(&session.node("info_box", &[id]).control, ControlState::Button(button) if button.checked());
    assert!(checked(&session, "tab_all") && !checked(&session, "tab_hp"));
    // The box shows the newest rows that fit, at least two: those of the held tab's groups only.
    let newest = |session: &Session, lines: &[String]| {
        let rows = shown(session);
        assert!(
            rows.len() >= 2 && lines.ends_with(&rows),
            "{rows:?} are the newest of {lines:?}"
        );
    };
    newest(&session, &interleaved);
    session.button("info_box", &["tab_hp"]);
    newest(&session, &hp_lines);
    assert!(checked(&session, "tab_hp") && !checked(&session, "tab_all"));
    session.button("info_box", &["tab_system"]);
    newest(&session, &mp_lines);
    session.button("info_box", &["tab_all"]);
    newest(&session, &interleaved);
}

// HUD-108A (Q-2405): `hud.chat.buttons` gives further chat buttons the task bar's actions: a click opens its window,
// `none` is drawn and does nothing, and one with `show_when` shows only while its terms hold.
#[test]
fn hud_108a_q2405_chat_buttons_act_as_task_bar_buttons() {
    let mut source = source(
        "chat.buttons = [{ control = 'btn_room', action = 'window', arg = 'status' }, { control = 'btn_palette', action = 'none' }, \
         { control = 'btn_rest', action = 'posture', show_when = 'sitting' }]",
    );
    let asset = "ui/hud/chat.cslayout";
    let mut window = layout::read(&source.read(asset, 128 * 1024).unwrap()).unwrap();
    let button = window.root.find_child("say").unwrap().clone();
    for (i, id) in ["btn_room", "btn_palette", "btn_rest"].into_iter().enumerate() {
        let x = 150 + (i as i32) * 24;
        let mut node = button.clone();
        node.id = id.into();
        node.rect = [x, 15, x + 20, 28];
        window.root.children.push(node);
    }
    source.insert(asset, layout::write(&window).unwrap());
    let mut session = Session::new(&source, script([]));
    let shown = |session: &Session, id: &str| {
        let tree = &session.window("chat").tree;
        tree.is_visible(tree.find([id]).unwrap())
    };
    let status_open = |session: &Session| {
        let ui = &session.host.front.ui.windows;
        ui.named_window("status")
            .and_then(|id| ui.window(id))
            .is_some_and(|window| window.visible())
    };
    assert!(shown(&session, "btn_palette") && !shown(&session, "btn_rest"));
    assert!(!status_open(&session));
    let sent = session.recording.messages().len();
    session.button("chat", &["btn_palette"]);
    assert!(!status_open(&session));
    assert_eq!(session.recording.messages().len(), sent);
    session.button("chat", &["btn_room"]);
    assert!(status_open(&session));
}
