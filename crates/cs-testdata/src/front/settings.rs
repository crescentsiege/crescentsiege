//! Synthetic settings layouts, profile and options capture (T-SET-07, 09, 10, 11, MAP-451).

use std::{error::Error, fmt::Write, fs, path::Path};

use cs_formats::layout::{self, ButtonMode, Entry, Font, Layout, LayoutNode, NodeKind, Rect, Text, registry};
use cs_profile::{MemorySource, engine::settings::FILE};

const REGISTRY: &str = r#"
[login]
layout = 'ui/login.cslayout'
[message_box]
layout = 'ui/message.cslayout'
[preferences]
layout = 'ui/prefs.cslayout'
[exit_menu]
layout = 'ui/exit.cslayout'
[field_panel]
layout = 'ui/field-panel.cslayout'
"#;

const STRINGS: &str = r#"
settings.unsaved = 'Save your changes?'
settings.binding_press = 'Press a key'
settings.binding_conflict = '{key} belongs to {action}'
settings.binding_reserved = '{key} is reserved'
settings.restart_needed = 'Restart required'
settings.first = 'Primary'
settings.second = 'More controls'
settings.head = 'Editing'
settings.stats = '{fps:float:0} fps | {frame_ms:float:1} ms | {version}'
settings.action.move_forward = 'Advance'
settings.label."audio.music" = 'Music enabled'
settings.resolution = '{width} x {height}'
"#;

const BINDINGS: &str = r#"
bind = [
    { action = 'move_forward', keys = ['KeyW'] },
    { action = 'move_back', keys = ['KeyS'] },
    { action = 'screenshot', keys = ['ShiftLeft+KeyC'] },
    { action = 'window:preferences', keys = ['F6'] },
    { action = 'escape', keys = ['Escape'] },
    { action = 'gm_turbo', keys = ['PageUp'] },
]
"#;

const SETTINGS: &str = r#"
binding_columns = 2
reserved_chords = ["F9"]
exit_menu_options = 'preferences_button'

[locked]
"video.vsync" = true

[[window]]
name = 'preferences'
open_on = ['options', 'exit_menu']
on_close = 'ask'
on_close_by = { toggle = 'discard' }
stats_line = { control = 'stats', text = 'settings.stats', interval = 0.2 }
pages = [
  { id = 'primary', group = 'primary', selector = { button = 'primary_button' } },
  { id = 'more', group = 'more', selector = { tree = 'pages', entry = 0 }, title = 'settings.second',
    generate = { template = 'templates', area = 'rows', scroll = 'scroll', row_height = 16, rows = ROWS } },
]
controls = [
  { control = 'primary/music', setting = 'audio.music', kind = 'toggle',
    click_sets = [{ setting = 'video.shadows', value = false }] },
  { control = 'primary/reverb', setting = 'audio.effects', kind = 'toggle', immediate = true },
  { control = 'primary/bright', setting = 'video.brightness', kind = 'slider', positions = [0, 30], offset = 0.5, scale = 0.05,
    enable_if = { setting = 'audio.effects', equals = true } },
  { control = 'primary/shadow', setting = 'video.shadows', kind = 'radio', value = true },
  { control = 'primary/inactive', setting = 'interface.names', kind = 'toggle' },
  { control = 'primary/list', setting = 'interface.stats_corner', kind = 'list' },
  { control = 'primary/digits', setting = 'audio.effect_distance', kind = 'number', commit = 'primary/commit' },
  { control = 'primary/current', setting = 'audio.effect_distance', kind = 'value' },
  { prev = 'primary/prev', next = 'primary/next', label = 'primary/step_value', setting = 'video.terrain_detail', kind = 'stepper', wrap = true },
  { control = 'primary/forward', setting = 'input.bindings', kind = 'binding', action = 'move_forward', slot = 0 },
  { control = 'primary/backward', setting = 'input.bindings', kind = 'binding', action = 'move_back', slot = 0 },
  { control = 'primary/resolution', setting = 'video.resolution', kind = 'radio', value = [1600, 900] },
]
commands = [
  { control = 'apply', command = 'apply' },
  { control = 'cancel', command = 'cancel' },
  { control = 'close', command = 'close' },
  { control = 'reset', command = 'reset_bindings' },
  { control = 'defaults', command = 'defaults_all' },
]

[[window]]
name = 'field_panel'
tab = 'tab'
root = 'settings_tab'
hide = ['other_tab']
on_close = 'apply'
on_page_change = 'apply'
pages = [
  { id = 'another', group = 'another', selector = { button = 'settings_tab/another_button' } },
  { id = 'colour', group = 'colour', selector = { button = 'settings_tab/colour_button' } },
]
controls = [
  { control = 'colour/shadows', setting = 'video.shadows', kind = 'toggle' },
]
"#;

pub fn source(rows: usize, rebinding: bool, confirm: bool) -> Result<MemorySource, Box<dyn Error>> {
    let content = super::login::source(false, false)?
        .with(registry::ASSET_ID, REGISTRY)
        .with(
            "profile/front/front.toml",
            format!("[loading]\nversion_source = 'fixed'\nversion_value = 'Fixture v7'\n[login]\noptions_confirm = {confirm}"),
        )
        .with("strings/en/settings.toml", STRINGS)
        .with(
            "strings/en/front.toml",
            "\"front.login.options\" = 'Open preferences?'",
        )
        .with(
            "profile/controls/controls.toml",
            format!("rebinding = {rebinding}"),
        )
        .with("profile/controls/bindings.toml", BINDINGS)
        .with(FILE, settings(rows))
        .with("ui/prefs.cslayout", layout::write(&preferences())?)
        .with("ui/field-panel.cslayout", layout::write(&field_panel(false))?)
        .with("ui/exit.cslayout", layout::write(&exit_menu())?);
    Ok(content)
}

fn settings(rows: usize) -> String {
    let mut kinds = vec![
        "{ header = 'settings.head' }",
        "'audio.music'",
        "'video.vsync'",
        "'video.terrain_detail'",
        "'audio.music_volume'",
        "'bindings'",
    ];
    // Four rebindable actions survive, and the locked setting is filtered out.
    kinds.extend(
        [
            "{ header = 'settings.head' }",
            "'audio.music'",
            "'video.terrain_detail'",
            "'audio.music_volume'",
        ]
        .into_iter()
        .cycle()
        .take(rows.saturating_sub(8)),
    );
    SETTINGS.replace("ROWS", &format!("[{}]", kinds.join(", ")))
}

pub const CAPTURE: &str = r#"
id = 'options-colour-harbor-a'
kind = 'screenshot'
zone = 'zones/synthetic.cszone'
viewport = { width = 64, height = 48 }
notes = 'New character: Shorefolk Courier.'
[[mask]]
rect = [16, 0, 48, 48]
reason = 'World background'
[[mask]]
rect = [0, 12, 16, 36]
reason = 'World background'
[settings]
'video.shadows' = false
"#;

pub fn capture_content(root: &Path) -> Result<(), Box<dyn Error>> {
    crate::generate_with_looks(root)?;
    write(
        root,
        "profile/ui/windows.toml",
        "[field_panel]\nlayout = 'ui/field-panel.cslayout'",
    )?;
    let settings = SETTINGS
        .split_once("[[window]]")
        .and_then(|(_, rest)| rest.split_once("[[window]]"))
        .map(|(_, hosted)| hosted)
        .ok_or("missing hosted fixture")?;
    write(root, FILE, format!("[[window]]{settings}"))?;
    write(
        root,
        "ui/field-panel.cslayout",
        layout::write(&field_panel(true))?,
    )?;
    let mut descriptor = String::new();
    for index in 0..3 {
        writeln!(
            descriptor,
            "[[slots]]\nindex = {index}\nposition = [0, 0, 0]\nheading = 0\ncreate_heading = 0\nspot_from = [0, 1, 0]"
        )?;
    }
    write(root, "profile/front/scenes/harbor.toml", descriptor)?;
    write(
        root,
        "tables/nations.toml",
        r#"
[[row]]
id = 7
name = 'settings.nation.harbor'
select_scene = 'profile/front/scenes/harbor.toml'
"#,
    )?;
    write(
        root,
        "tables/races.toml",
        r#"
[[row]]
id = 31
nation = 7
name = 'settings.race.shorefolk'
default_class = 44
looks = 1
select_character = 'looks/1.cschr'
"#,
    )?;
    write(
        root,
        "tables/classes.toml",
        r#"
[[row]]
id = 44
nation = 7
name = 'settings.class.courier'
"#,
    )?;
    write(
        root,
        "strings/en/settings.toml",
        r#"
settings.nation.harbor = 'Harbor'
settings.race.shorefolk = 'Shorefolk'
settings.class.courier = 'Courier'
"#,
    )?;
    // The two appearances are solid, exact sRGB colours, independent of the world renderer.
    let textures = root.join("capture-textures");
    super::captures::write_content(&textures)?;
    for texture in ["login", "logo"] {
        let id = format!("textures/{texture}.ktx2");
        write(root, &id, fs::read(textures.join(&id))?)?;
    }
    fs::remove_dir_all(textures)?;
    Ok(())
}

fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

fn preferences() -> Layout {
    let primary = group(
        "primary",
        [0, 42, 320, 155],
        vec![
            button("music", [0, 0, 30, 16], true),
            button("reverb", [32, 0, 62, 16], true),
            button("shadow", [64, 0, 94, 16], true),
            button("inactive", [230, 0, 260, 16], true),
            slider("bright", [0, 22, 102, 34], false),
            binding("forward", [100, 0, 145, 16]),
            binding("backward", [145, 0, 190, 16]),
            button("resolution", [196, 0, 226, 16], true),
            button("prev", [0, 44, 24, 60], false),
            button("next", [100, 44, 124, 60], false),
            text("step_value", [26, 44, 98, 60]),
            node(
                "list",
                [200, 22, 316, 105],
                NodeKind::List {
                    font: font(),
                    row_colour: 0xffff_ffff,
                },
            ),
            node(
                "digits",
                [0, 68, 55, 84],
                NodeKind::Entry(Entry {
                    text: text_spec(),
                    password: false,
                    digits: true,
                    multi_line: false,
                    auto_scroll: false,
                    replace_on_first_key: true,
                    max_bytes: 20,
                }),
            ),
            button("commit", [57, 68, 82, 84], false),
            text("current", [84, 68, 120, 84]),
        ],
    );
    let mut templates = group(
        "templates",
        [0, 0, 128, 80],
        vec![
            row("row_header", vec![]),
            row("row_toggle", vec![button("toggle", [80, 0, 100, 16], true)]),
            row(
                "row_stepper",
                vec![
                    button("prev", [80, 0, 100, 16], false),
                    button("next", [100, 0, 120, 16], false),
                    text("value", [120, 0, 168, 16]),
                ],
            ),
            row(
                "row_slider",
                vec![
                    slider("slider", [80, 0, 145, 16], false),
                    text("value", [146, 0, 180, 16]),
                ],
            ),
            row(
                "row_binding",
                (0..4)
                    .map(|column| {
                        let left = 80 + column * 35;
                        binding(&format!("binding_{column}"), [left, 0, left + 35, 16])
                    })
                    .collect(),
            ),
        ],
    );
    templates.hidden = true;
    let more = group(
        "more",
        [0, 42, 316, 155],
        vec![
            templates,
            group("rows", [0, 0, 256, 80], vec![]),
            slider("scroll", [258, 0, 274, 80], true),
        ],
    );
    layout(group(
        "root",
        [0, 0, 320, 190],
        vec![
            button("primary_button", [0, 0, 55, 20], true),
            node("pages", [62, 0, 148, 38], NodeKind::Tree),
            text("stats", [154, 0, 320, 26]),
            primary,
            more,
            button("apply", [0, 157, 47, 185], false),
            button("cancel", [49, 157, 95, 185], false),
            button("close", [97, 157, 143, 185], false),
            button("reset", [145, 157, 191, 185], false),
            button("defaults", [193, 157, 240, 185], false),
        ],
    ))
}

fn field_panel(pixel_fixture: bool) -> Layout {
    let mut shadows = button("shadows", [0, 0, 16, 12], true);
    if pixel_fixture {
        shadows.children = vec![
            image("normal", [0, 0, 16, 12], "textures/login.ktx2", 0),
            image("checked", [0, 0, 16, 12], "textures/logo.ktx2", 1),
        ];
    }
    let mut settings = group(
        "settings_tab",
        [0, 0, 64, 48],
        vec![
            group("colour", [0, 0, 32, 20], vec![shadows]),
            group("another", [0, 0, 32, 20], vec![]),
            button("colour_button", [0, 24, 16, 40], true),
            button("another_button", [21, 24, 40, 40], true),
        ],
    );
    settings.hidden = true;
    layout(group(
        "root",
        [0, 0, 64, 48],
        vec![
            settings,
            group("other_tab", [0, 0, 32, 12], vec![]),
            button("tab", [48, 0, 64, 16], true),
        ],
    ))
}

fn exit_menu() -> Layout {
    layout(group(
        "root",
        [0, 0, 40, 40],
        vec![button("preferences_button", [0, 0, 40, 40], false)],
    ))
}

fn node(id: &str, rect: Rect, kind: NodeKind) -> LayoutNode {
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
        children: vec![],
    }
}

fn layout(root: LayoutNode) -> Layout {
    Layout {
        format: layout::FORMAT_VERSION,
        design_size: [1024, 768],
        root,
    }
}

fn group(id: &str, rect: Rect, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode {
        children,
        ..node(id, rect, NodeKind::Window { styles: vec![] })
    }
}

fn row(id: &str, mut controls: Vec<LayoutNode>) -> LayoutNode {
    controls.insert(0, text("label", [0, 0, 80, 16]));
    group(id, [0, 0, 256, 16], controls)
}

fn font() -> Font {
    Font {
        role: "ui".into(),
        size: 10.0,
        bold: false,
        italic: false,
    }
}

fn text_spec() -> Text {
    Text {
        font: font(),
        colour: 0xffff_ffff,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    }
}

fn text(id: &str, rect: Rect) -> LayoutNode {
    node(id, rect, NodeKind::Text(text_spec()))
}

fn button(id: &str, rect: Rect, toggle: bool) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Button {
            mode: if toggle {
                ButtonMode::Toggle
            } else {
                ButtonMode::Push
            },
            hit: None,
        },
    )
}

fn binding(id: &str, rect: Rect) -> LayoutNode {
    LayoutNode {
        children: vec![text("key", [0, 0, 34, 16])],
        ..button(id, rect, false)
    }
}

fn image(id: &str, rect: Rect, texture: &str, role: u32) -> LayoutNode {
    LayoutNode {
        role,
        ..node(
            id,
            rect,
            NodeKind::Image {
                texture: Some(texture.into()),
                uv: [0., 0., 1., 1.],
                animated: false,
                fps: 0.,
            },
        )
    }
}

fn slider(id: &str, rect: Rect, vertical: bool) -> LayoutNode {
    LayoutNode {
        children: vec![image("thumb", [0, 0, 4, 8], "ui/thumb.ktx2", 1)],
        ..node(id, rect, NodeKind::Slider { vertical })
    }
}
