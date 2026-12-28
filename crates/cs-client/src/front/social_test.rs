//! In-process social fixtures using the real profile, layout and session codecs.

use std::{cell::RefCell, collections::VecDeque, fmt::Write, rc::Rc, sync::OnceLock};

use cs_formats::layout::{self, Layout, LayoutNode, NodeKind, registry};
use cs_profile::{EngineTables, MANIFEST_ID, MemorySource, Profile, ProfileSchema, engine};
use cs_proto as wire;
use cs_ui::{BoxAnswer, NodeId, UiEvent, UiFrame, tree::UiNode, windows::WindowId};

use super::{
    FrontOptions, FrontRuntime, Screen, ScreenAction, SessionPort,
    messages::{ClientMessage, SessionRole},
    roles::FrontContent,
    session::{SessionError, SessionEvent},
};
use crate::{
    net::test_wire,
    session::{m11, messages::ClientMessage as WorldRequest},
};

type Packet = (u16, Vec<u8>);

#[derive(Default)]
struct Mailbox {
    replies: VecDeque<Packet>,
    requests: Vec<Packet>,
}

struct Port(Rc<RefCell<Mailbox>>);

impl Port {
    fn record(&self, message: wire::ClientMessage) -> Result<(), SessionError> {
        let bytes = message
            .encode(wire::PROTOCOL_VERSION.minor)
            .map_err(|error| SessionError(error.to_string()))?;
        self.0.borrow_mut().requests.push((message.id(), bytes));
        Ok(())
    }
}

impl SessionPort for Port {
    fn connect(&mut self, _: SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
        panic!("social unit tests start in the world")
    }

    fn send(&mut self, _: SessionRole, _: ClientMessage) -> Result<(), SessionError> {
        panic!("unexpected front-end request")
    }

    fn send_m11(&mut self, message: m11::ClientMessage) -> Result<(), SessionError> {
        self.record(test_wire::social(message))
    }

    fn send_world(&mut self, message: WorldRequest) -> Result<(), SessionError> {
        self.record(test_wire::world(message).expect("wire world request"))
    }

    fn close(&mut self, _: SessionRole) {}

    fn poll(&mut self) -> Option<SessionEvent> {
        let (id, bytes) = self.0.borrow_mut().replies.pop_front()?;
        test_wire::received(wire::ServerMessage::decode(id, &bytes, wire::PROTOCOL_VERSION.minor).unwrap())
    }
}

pub(crate) struct Fixture {
    pub(crate) front: FrontRuntime,
    port: Rc<RefCell<Mailbox>>,
}

pub(crate) fn profile(source: &MemorySource) -> Profile {
    static SCHEMA: OnceLock<(ProfileSchema, EngineTables)> = OnceLock::new();
    let (schema, tables) = SCHEMA.get_or_init(|| {
        (
            engine::profile_schema().unwrap(),
            engine::engine_tables().unwrap(),
        )
    });
    Profile::load(source, schema, tables).unwrap()
}

pub(crate) const DEFAULT_HUD: &str = r#"
chat.channels = [
    {name="say", receive=["say"], send="say", route="info"},
    {name="gm", receive=["gm"], route="info"},
    {name="whisper", receive=["whisper"], send="whisper", prefix="@", route="whisper"},
    {name="clan", receive=["clan"], route="info"},
]
"#;

pub(crate) fn source(social: &str) -> MemorySource {
    MemorySource::new()
        .with(
            MANIFEST_ID,
            "name='social-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social','hud']",
        )
        .with("profile/social.toml", social)
        .with("profile/hud.toml", DEFAULT_HUD)
        .with("strings/en/hud.toml", "\"hud.chat.line\"='{name}: {text}'")
}

impl Fixture {
    pub(crate) fn new(
        social: &str,
        layouts: &[(&str, &[&str])],
        edit: impl FnOnce(&mut MemorySource),
    ) -> Self {
        let mut source = source(social);
        let mut registry = String::new();
        for &(name, paths) in layouts {
            let asset = format!("ui/{name}.cslayout");
            writeln!(registry, "[{name}]\nlayout='{asset}'").unwrap();
            if matches!(
                name,
                "whisper_open" | "whisper_folded" | "room_title" | "message_box"
            ) {
                writeln!(registry, "template=true").unwrap();
            }
            source.insert(asset, layout::write(&fixture_layout(paths)).unwrap());
        }
        source.insert(registry::ASSET_ID, registry);
        edit(&mut source);
        let profile = profile(&source);
        let content = FrontContent::load(profile.clone(), &source).unwrap();
        let port = Rc::new(RefCell::new(Mailbox::default()));
        let mut front = FrontRuntime::new(
            FrontOptions {
                language: "en".into(),
                viewport: [640, 480],
                ..FrontOptions::default()
            },
            profile,
            Ok(content),
            Box::new(Port(Rc::clone(&port))),
        )
        .unwrap();

        front.screen = Screen::CharacterSelect;
        front.select.selecting = Some(1);
        front.pending_screen = None;
        front.world_connected = true;
        front.ui_enabled = true;
        front.nation = Some(1);
        front.time.fixed = true;
        let mut fixture = Self { front, port };
        fixture.reply(wire::ServerMessage::EnterWorld(wire::EnterWorld {
            zone: 7,
            position: [0.0; 3],
            heading: 0.0,
            entity: 1,
            tick: 0,
            tick_rate: 30,
            time_of_day: 0.0,
            self_state: wire::CharState {
                id: 1,
                name: "Aster".into(),
                nation: 1,
                race: 1,
                class: 1,
                level: 10,
                zone: 7,
                appearance: vec![],
                equipment: vec![],
                hp: 50,
                hp_max: 50,
                mp: 10,
                mp_max: 10,
                stats: vec![],
                experience: 0,
                experience_next: 100,
                flags: 0,
                social: None,
            },
        }));
        assert!(fixture.front.player.is_some());
        fixture.front.screen = Screen::World;
        fixture.front.enter_world();
        fixture.requests();
        fixture
    }

    pub(crate) fn reply(&mut self, message: wire::ServerMessage) {
        let bytes = message.encode(wire::PROTOCOL_VERSION.minor).unwrap();
        self.port.borrow_mut().replies.push_back((message.id(), bytes));
        assert!(self.front.receive(None));
    }

    pub(crate) fn spawn(
        &mut self,
        id: u32,
        name: &str,
        nation: u8,
        position: [f32; 3],
        social: Option<wire::SocialTag>,
    ) {
        self.reply(wire::ServerMessage::EntitySpawn(wire::EntitySpawn {
            id,
            kind: wire::EntityKind::Player,
            template: 0,
            name: name.into(),
            position,
            heading: 0.0,
            nation,
            level: 10,
            hp_pct: 100,
            state: 0,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: Some(wire::PlayerLooks { race: 1, class: 1 }),
            wear: None,
            social: Some(social.unwrap_or(wire::SocialTag {
                clan: None,
                mark: 0,
                room: None,
            })),
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        }));
    }

    pub(crate) fn chat(&mut self, channel: wire::ChatChannel, from: &str, text: &str, gm: bool) {
        self.reply(wire::ServerMessage::ChatReceive(wire::ChatReceive {
            channel,
            from_id: None,
            from: from.into(),
            text: text.into(),
            sender: Some(wire::ChatSender { nation: 1, gm }),
            to: None,
        }));
    }

    pub(crate) fn requests(&self) -> Vec<wire::ClientMessage> {
        self.port
            .borrow_mut()
            .requests
            .drain(..)
            .map(|(id, bytes)| wire::ClientMessage::decode(id, &bytes, wire::PROTOCOL_VERSION.minor).unwrap())
            .collect()
    }

    pub(crate) fn at(&mut self, now: f64) {
        assert!(now >= self.front.time.now);
        self.front.time.now = now;
        self.front.time.number += 1;
    }

    pub(crate) fn window(&self, name: &str) -> WindowId {
        self.front
            .hud()
            .and_then(|hud| hud.m11_window(name))
            .or_else(|| self.front.ui.windows.named_window(name))
            .unwrap_or_else(|| panic!("missing window {name}"))
    }

    pub(crate) fn visible(&self, name: &str) -> bool {
        self.front
            .ui
            .windows
            .window(self.window(name))
            .unwrap()
            .accepts_input()
    }

    pub(crate) fn control(&self, name: &str, path: &str) -> NodeId {
        self.front
            .ui
            .windows
            .window(self.window(name))
            .unwrap()
            .tree
            .find(path.split('/'))
            .unwrap_or_else(|| panic!("missing control {name}/{path}"))
    }

    pub(crate) fn node(&self, name: &str, path: &str) -> &UiNode {
        self.front
            .ui
            .windows
            .window(self.window(name))
            .unwrap()
            .tree
            .node(self.control(name, path))
            .unwrap()
    }

    pub(crate) fn text(&self, name: &str, path: &str) -> &str {
        self.node(name, path).text.as_deref().unwrap_or_default()
    }

    pub(crate) fn set_entry(&mut self, name: &str, path: &str, value: &str) {
        let id = self.window(name);
        let node = self.control(name, path);
        let node = self
            .front
            .ui
            .windows
            .window_mut(id)
            .unwrap()
            .tree
            .node_mut(node)
            .unwrap();
        assert!(matches!(node.kind, NodeKind::Entry(_)));
        node.text = Some(value.into());
    }

    pub(crate) fn click(&self, window: &str, path: &str) -> UiFrame {
        UiFrame {
            events: vec![UiEvent::Click {
                node: self.control(window, path),
            }],
            ..UiFrame::default()
        }
    }

    pub(crate) fn answer(&mut self, role: &str, answer: BoxAnswer) {
        assert!(self.front.dispatch(ScreenAction::BoxAnswer {
            role: role.into(),
            answer,
            text: None
        }));
    }
}

pub(crate) fn fixture_layout(paths: &[&str]) -> Layout {
    let height = ((paths.len() as i32 + 2) / 3 * 20).max(120);
    let mut root = fixture_node("root", [0, 0, 160, height]);
    for (index, path) in paths.iter().enumerate() {
        let mut parent = &mut root;
        let mut parts = path.split('/').peekable();
        while let Some(id) = parts.next() {
            if parts.peek().is_some() {
                parent = parent.children.iter_mut().find(|node| node.id == id).unwrap();
            } else {
                let left = (index % 3) as i32 * 50;
                let top = (index / 3) as i32 * 20;
                parent
                    .children
                    .push(fixture_node(id, [left, top, left + 48, top + 19]));
            }
        }
    }
    Layout {
        format: layout::FORMAT_VERSION,
        design_size: [640, 480],
        root,
    }
}

fn fixture_node(id: &str, rect: layout::Rect) -> LayoutNode {
    let font = layout::Font {
        role: "ui".into(),
        size: 12.0,
        bold: false,
        italic: false,
    };
    let text = layout::Text {
        font: font.clone(),
        colour: u32::MAX,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    };
    let lower = id.to_ascii_lowercase();
    let kind = if lower.starts_with("btn")
        || lower.starts_with("bt_")
        || matches!(id, "ok" | "yes" | "no" | "cancel")
    {
        NodeKind::Button {
            mode: Default::default(),
            hit: None,
        }
    } else if lower.starts_with("edit_") || id == "exit_room_secret" {
        NodeKind::Entry(layout::Entry {
            text,
            password: false,
            digits: false,
            multi_line: false,
            auto_scroll: true,
            replace_on_first_key: false,
            max_bytes: 48,
        })
    } else if lower.starts_with("list_") {
        NodeKind::List {
            font,
            row_colour: u32::MAX,
        }
    } else if lower.starts_with("image_") || lower.starts_with("img_") {
        NodeKind::Image {
            texture: None,
            uv: [0.0, 0.0, 1.0, 1.0],
            animated: false,
            fps: 0.0,
        }
    } else if lower.starts_with("area_") {
        NodeKind::Area {
            area_kind: layout::AreaKind::Name("fixture".into()),
        }
    } else if lower.starts_with("scr") {
        NodeKind::Scrollbar { vertical: true }
    } else if lower.starts_with("group_") || lower.starts_with("base_") || id == "root" {
        NodeKind::Window { styles: vec![] }
    } else {
        NodeKind::Text(text)
    };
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
