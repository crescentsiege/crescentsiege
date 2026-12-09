//! Synthetic content for the splash, login, world list and nation tests.

use std::fmt::Write;

use cs_formats::{
    layout::{self, Entry, Font, Layout, LayoutNode, NodeKind, Rect, Text, registry},
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_profile::{
    MANIFEST_ID, MemorySource,
    engine::{engine_tables, front::FRONT_FILE},
};

pub const ACCOUNT: &str = "fixture-login-token";
pub const PASSWORD: &str = "fixture-password-token";
pub const FRONT: &str = r#"
music = "audio/music.flac"
[world_list]
separator = "|"
max_groups = 5
"#;
pub const SPLASH: &str = r#"
backdrop = 0xff102030
sound = "audio/logo.flac"
sound_fade_group = 2
groups = [
  { id = "logo_1", fade_in = 1.5, hold = 1.4, fade_out = 1.5 },
  { id = "logo_2", fade_in = 1.0, hold = 1.4, fade_out = 1.0 },
  { id = "logo_3", fade_in = 1.5, hold = 1.4, fade_out = 1.5 },
  { id = "logo_4", fade_in = 1.5, hold = 1.4, fade_out = 1.5 },
  { id = "logo_5", fade_in = 1.5, hold = 1.4, fade_out = 1.5 },
]
"#;
pub const WORLDS: &str = r#"
worlds = [
  { id = 1, name = "A|one", band = "low" },
  { id = 2, name = "A|two", band = "medium" },
  { id = 3, name = "B|three", band = "high", status = "maintenance" },
  { id = 4, name = "four", band = "full" },
  { id = 5, name = "A|locked", status = "locked" },
]
"#;
pub const STRINGS: &str = r#"
"front.login.connect_failed" = "Login {server} ({code})"
"front.login.banned" = "Banned until {until}"
"front.login.rate_limited" = "Retry in {seconds}"
"front.world.connect_failed" = "World {server} ({code})"
"front.world.login_failed" = "World {server} ({code})"
"front.zone.load_failed" = "Zone {zone} could not be loaded"
"front.introduction.default" = "No introduction yet."
"front.nation.confirm" = "Join this nation?"
"front.fixture.first" = "First nation history."
"front.fixture.second" = "Second nation history."
"front.fixture.king" = "Ruler:"
"front.fixture.motd" = "Line\njoined#First body#Next#Second body#Last#Third body#Dropped#Fourth body"
"#;
const REGISTRY: &str = r#"
[login]
layout = "ui/login.cslayout"
place = "centre"
[world_entry]
layout = "ui/world-entry.cslayout"
template = true
[splash]
layout = "ui/splash.cslayout"
place = "centre"
[nation_select]
layout = "ui/nation.cslayout"
[cursor]
layout = { "1" = "ui/cursor-a.cslayout", "2" = "ui/cursor-b.cslayout" }
[message_box]
layout = "ui/message.cslayout"
"#;
const CONFIRMATION: &str = r#"
[nation_confirm]
layout = "ui/confirmation.cslayout"
"#;

pub fn stub(notices: &str, answers: &str) -> String {
    format!("account = {{ name = '{ACCOUNT}', password = '{PASSWORD}' }}\n{WORLDS}\n{notices}\n{answers}")
}

pub fn source(two_nations: bool, confirmation: bool) -> Result<MemorySource, Box<dyn std::error::Error>> {
    let mut source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name = 'test-front'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
        )
        .with(FRONT_FILE, FRONT)
        .with(
            registry::ASSET_ID,
            if confirmation {
                format!("{REGISTRY}{CONFIRMATION}")
            } else {
                REGISTRY.into()
            },
        )
        .with("strings/en/front.toml", STRINGS)
        .with("ui/login.cslayout", layout::write(&layout(login()))?)
        .with("ui/world-entry.cslayout", layout::write(&layout(world_entry()))?)
        .with("ui/splash.cslayout", layout::write(&layout(splash()))?)
        .with("ui/nation.cslayout", layout::write(&layout(nation()))?)
        .with("ui/confirmation.cslayout", layout::write(&layout(confirm()))?)
        .with("ui/message.cslayout", layout::write(&layout(message_box()))?)
        .with("ui/cursor-a.cslayout", layout::write(&layout(cursor("a")))?)
        .with("ui/cursor-b.cslayout", layout::write(&layout(cursor("b")))?)
        .with(
            "audio/logo.flac",
            include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac").to_vec(),
        )
        .with(
            "audio/music.flac",
            include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac").to_vec(),
        );
    let declarations = engine_tables()?;
    let nation_schema = declarations.get("nations").ok_or("missing nations schema")?;
    let mut builder = TableBuilder::new(nation_schema);
    let mut scene = String::new();
    for index in 0..3 {
        writeln!(
            scene,
            "[[slots]]\nindex = {index}\nposition = [0, 0, 0]\nheading = 0\ncreate_heading = 0\nspot_from = [0, 1, 0]"
        )?;
    }
    const SCENE: &str = "profile/front/scenes/fixture.toml";
    for (id, history) in [(1u32, "front.fixture.first"), (2, "front.fixture.second")]
        .into_iter()
        .take(if two_nations { 2 } else { 1 })
    {
        builder.push_row(
            RowInput::new(())
                .with("id", id)
                .with("name", history)
                .with("history", history)
                .with("king_label", "front.fixture.king")
                .with("select_scene", SCENE),
        );
    }
    source.insert(SCENE, scene);
    source.insert(
        "tables/nations.cstbl",
        builder.finish(&NoResolver)?.bytes().to_vec(),
    );
    Ok(source)
}

fn node(id: impl Into<String>, rect: Rect, kind: NodeKind) -> LayoutNode {
    LayoutNode {
        id: id.into(),
        rect,
        kind,
        role: 0,
        drag: None,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: Vec::new(),
    }
}

fn window(id: &str, rect: Rect, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode {
        children,
        ..node(id, rect, NodeKind::Window { styles: vec![] })
    }
}

fn layout(root: LayoutNode) -> Layout {
    Layout {
        format: layout::FORMAT_VERSION,
        design_size: [1024, 768],
        root,
    }
}

fn button(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Button {
            mode: Default::default(),
            hit: None,
        },
    )
}

fn text_spec() -> Text {
    Text {
        font: Font {
            role: "ui".into(),
            size: 10.0,
            bold: false,
            italic: false,
        },
        colour: 0xffff_ffff,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    }
}

fn text(id: impl Into<String>, rect: Rect) -> LayoutNode {
    node(id, rect, NodeKind::Text(text_spec()))
}

fn entry(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Entry(Entry {
            text: text_spec(),
            password: false,
            digits: false,
            multi_line: false,
            auto_scroll: false,
            replace_on_first_key: false,
            max_bytes: 200,
        }),
    )
}

fn image(id: impl Into<String>, rect: Rect, path: &str) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Image {
            texture: Some(path.into()),
            uv: [0.0, 0.0, 8.0, 8.0],
            animated: false,
            fps: 0.0,
        },
    )
}

fn login() -> LayoutNode {
    let panel = window(
        "panel_account",
        [10, 10, 330, 240],
        vec![
            entry("account", [10, 10, 200, 34]),
            entry("password", [10, 45, 200, 70]),
            button("submit", [10, 80, 90, 105]),
            button("quit", [100, 80, 150, 105]),
            button("options", [10, 108, 90, 135]),
            button("homepage", [100, 108, 150, 135]),
            button("register", [160, 108, 240, 135]),
        ],
    );
    let mut groups = vec![button("connect", [10, 220, 90, 244])];
    for n in 1..=4 {
        let top = n * 25;
        groups.push(text(format!("group_{n}"), [10, top, 125, top + 22]));
        for (side, x) in [("left", 0), ("right", 125)] {
            groups.push(image(
                format!("group_{n}_{side}"),
                [x, top, x + 8, top + 8],
                "ui/mark.ktx2",
            ));
        }
    }
    let mut children = vec![
        panel,
        window("world_list", [40, 20, 200, 270], groups),
        window(
            "introduction",
            [50, 10, 350, 170],
            vec![
                text("king_1", [10, 10, 100, 24]),
                text("text_1", [10, 25, 220, 45]),
                text("king_2", [10, 55, 100, 70]),
                text("text_2", [10, 75, 220, 90]),
            ],
        ),
        text("account_status", [5, 2, 200, 8]),
    ];
    for k in 1..=3 {
        let mut notices = vec![button("close", [5, k * 50 + 5, 60, k * 50 + 26])];
        for n in 1..=k {
            let top = (n - 1) * 50;
            notices.push(text(format!("title_{n}"), [5, top, 180, top + 20]));
            notices.push(text(format!("body_{n}"), [5, top + 22, 180, top + 44]));
        }
        children.push(window(
            &format!("notice_{k}"),
            [10, 10, 210, k * 50 + 40],
            notices,
        ));
    }
    window("root", [0, 0, 400, 300], children)
}

fn world_entry() -> LayoutNode {
    let mut children = vec![text("name", [0, 0, 75, 22])];
    for n in 1..=12 {
        children.push(image(format!("gauge_{n}"), [76, 4, 114, 18], "ui/gauge.ktx2"));
    }
    window(
        "root",
        [0, 0, 115, 22],
        vec![window("entry", [0, 0, 115, 22], children)],
    )
}

fn splash() -> LayoutNode {
    let mut children = vec![image("unlisted", [0, 0, 8, 8], "ui/unlisted.ktx2")];
    for i in 1..=5 {
        children.push(window(
            &format!("logo_{i}"),
            [0, 0, 128, 96],
            vec![image("image", [0, 0, 128, 96], &format!("ui/logo-{i}.ktx2"))],
        ));
    }
    window("root", [0, 0, 128, 96], children)
}

fn nation() -> LayoutNode {
    window(
        "root",
        [20, 15, 300, 155],
        vec![
            button("nation_1", [5, 5, 85, 35]),
            text("text_1", [5, 40, 135, 65]),
            button("nation_2", [145, 5, 225, 35]),
            text("text_2", [145, 40, 275, 65]),
            button("back", [5, 100, 85, 128]),
        ],
    )
}

fn confirm() -> LayoutNode {
    window(
        "root",
        [15, 30, 175, 110],
        vec![
            text("text", [5, 5, 155, 25]),
            button("ok", [5, 45, 70, 70]),
            button("cancel", [85, 45, 150, 70]),
        ],
    )
}

fn message_box() -> LayoutNode {
    window(
        "root",
        [0, 0, 200, 90],
        vec![
            text("message", [5, 5, 195, 40]),
            button("ok", [70, 45, 130, 75]),
            button("yes", [5, 45, 65, 75]),
            button("no", [135, 45, 195, 75]),
        ],
    )
}

fn cursor(variant: &str) -> LayoutNode {
    window(
        "root",
        [0, 0, 16, 16],
        vec![
            image("normal", [0, 0, 16, 16], &format!("ui/cursor-{variant}.ktx2")),
            image("click", [0, 0, 16, 16], &format!("ui/click-{variant}.ktx2")),
        ],
    )
}
