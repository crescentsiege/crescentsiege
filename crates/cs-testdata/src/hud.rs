//! Synthetic layout set for the headless HUD acceptance tests.

mod fidelity;
pub use fidelity::source as fidelity_source;

use std::fmt::Write;

use cs_formats::{
    layout::{self, AreaKind, Entry, Font, Layout, LayoutNode, NodeKind, Rect, Text, WindowStyle, registry},
    table::{NoResolver, RowInput, TableBuilder},
};
use cs_profile::{
    MANIFEST_ID, MemorySource, ProfileSource,
    engine::{
        controls::BINDINGS_FILE,
        engine_tables,
        hud::{HudString, WindowRole},
    },
};

pub const HUD: &str = r#"
vitals.delay = 0.1
vitals.rate = 100
vitals.mp_sets = [{ classes = [9], used = "hud.fixture.energy_used", gained = "hud.fixture.energy_gained" }]
exp.delay = 0.1
exp.rate = 200
exp.bonus_effects = [{ times = 2, effect = 72 }]
coords.z_sign = 1
alerts.attacked_interval = 0.3
alerts.sounds = { attacked = 1, death = 2 }
level_up.blink = ["btn_00"]
relation.neutral_nations = [0]
relation.neutral_types = [{ zones = [14], uses = ["name"], min_type = 5, nations = [2] }]
target.level_colours = [{ min = 1, max = 1, colour = 0xff040404 }, { min = 1, max = 7, colour = 0xff030303 }]
target.colours = { default = 0xff444444, rules = [
  { when = "npc_enemy", colour = 0xff333333 },
  { when = "npc_enemy & kind:monster", colour = 0xff222222 },
  { when = "npc_enemy & kind:monster & party", colour = 0xff111111 },
] }
taskbar.buttons = [
  { control = "btn_00", action = "window", arg = "inventory" },
  { control = "btn_01", action = "posture", show_when = ["standing", "nation:1"] },
  { control = "btn_02", action = "posture", show_when = "sitting" },
  { control = "btn_03", action = "command", arg = "hud.fixture.command", delay = 0.15 },
  { control = "btn_04", action = "confirm_window", arg = { text = "hud.fixture.confirm", window = "status" } },
  { control = "btn_05", action = "emote", arg = 9, off_zones = [14] },
  { control = "btn_06", action = "server", arg = "fixture", confirm = "hud.fixture.confirm" },
]
cmd.list = [
  { word = "hud.fixture.word", action = "emote", arg = 3 },
  { word = "hud.fixture.long_word", action = "emote", arg = 7 },
]

[windows.hp_bar]
search = ["root", "group_minimap"]
ids = { text_hp = "health_value", group_minimap = "nearby" }
[windows.task_bar]
search = ["root", "base_task00", "base_task01", "base_right", "base_menu"]
ids = { progress_exp = "xp_fill" }
"#;

const BINDINGS: &str = r#"
[[bind]]
action = "hud.minimap"
keys = ["KeyM"]
[[bind]]
action = "hud.world_map"
keys = ["KeyF"]
[[bind]]
action = "hud.names"
keys = ["KeyN"]
[[bind]]
action = "hud.chat_view"
keys = ["KeyV"]
[[bind]]
action = "hud.info_view"
keys = ["KeyI"]
[[bind]]
action = "hud.chat_focus"
keys = ["Enter"]
"#;

const WORDS: &str = r#"
"hud.vitals.value" = "{cur}/{max}"
"hud.vitals.hp_lost_from" = "{name}: -{amount} HP"
"hud.vitals.hp_lost" = "-{amount} HP"
"hud.vitals.hp_gained" = "+{amount} HP"
"hud.vitals.mp_used" = "-{amount} MP"
"hud.vitals.mp_gained" = "+{amount} MP"
"hud.exp.value" = "{percent:float:2}%"
"hud.exp.gained" = "+{amount} XP"
"hud.exp.lost" = "-{amount} XP"
"hud.exp.bonus" = "Bonus {times}"
"hud.coords.text" = "{x}, {z}"
"hud.fixture.energy_used" = "-{amount} energy"
"hud.fixture.energy_gained" = "+{amount} energy"
"hud.fixture.zone" = "Practice Field"
"hud.fixture.minimap_zone" = "Practice Grounds"
"hud.fixture.word" = "wave"
"hud.fixture.long_word" = "wave twice"
"hud.fixture.command" = "WAVE Twice"
"hud.fixture.confirm" = "Continue?"
"hud.fixture.alias_a" = "Visitor"
"hud.fixture.alias_b" = "Rival"
"hud.fixture.npc_title" = "Quartermaster"
"hud.fixture.shout" = "Welcome"
"hud.plate.gm_level" = " ({level})"
"hud.plate.gm_npc" = '#{id} type {type}'
"hud.plate.npc_title" = "[{title}]"
"hud.combat.missed" = "Missed {name}"
"hud.combat.logout_cancelled" = "Logout cancelled"
"hud.fixture.place" = "<b>North</b>/South"
"hud.death.respawn_prompt" = "Return to the field?"
"#;

pub fn source(hud: &str, missing: bool) -> Result<MemorySource, Box<dyn std::error::Error>> {
    source_with_strings(hud, missing, "")
}

pub fn source_with_strings(
    hud: &str,
    missing: bool,
    additional_strings: &str,
) -> Result<MemorySource, Box<dyn std::error::Error>> {
    let mut source = crate::front::login::source(true, false)?;
    let original = source.read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)?;
    let mut registry = String::from_utf8(original)?;
    for &role in WindowRole::ALL {
        if role == WindowRole::InfoBox && missing {
            continue;
        }
        let name = role.name();
        let destination = format!("ui/hud/{name}.cslayout");
        writeln!(registry, "[{name}]\nlayout = {destination:?}")?;
        match role {
            WindowRole::TaskBar => writeln!(
                registry,
                "place = {{ anchor = {{ edge = 'bottom-left' }} }}\nstyles = ['never_focus', 'always_on_top']"
            )?,
            WindowRole::HpBar => writeln!(registry, "styles = ['never_focus']")?,
            WindowRole::WhisperOpen | WindowRole::WhisperFolded => writeln!(registry, "template = true")?,
            _ => {}
        }
        source.insert(destination, layout::write(&layout(window(role, missing)))?);
    }
    for name in ["inventory", "status"] {
        let id = format!("ui/hud/{name}.cslayout");
        writeln!(registry, "[{name}]\nlayout = {id:?}\nplace = 'centre'")?;
        if name == "inventory" {
            writeln!(registry, "styles = ['hide_on_move']")?;
        }
        source.insert(id, layout::write(&layout(group(name, [0, 0, 160, 140], vec![])))?);
    }
    let mut strings = format!("{WORDS}{additional_strings}\n");
    for variant in HudString::ALL {
        let spec = variant.descriptor();
        if !spec.optional && !strings.contains(&format!("{:?}", spec.id)) {
            let arguments = if matches!(variant, HudString::ChatLine) {
                "{name}: {text}".to_owned()
            } else {
                spec.placeholders
                    .iter()
                    .map(|arg| format!("{{{arg}}}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            writeln!(strings, "{:?} = {arguments:?}", spec.id)?;
        }
    }
    if missing {
        strings = strings.replace("\"hud.coords.text\" = \"{x}, {z}\"\n", "");
    }

    let tables = engine_tables()?;
    let mut zones = TableBuilder::new(tables.get("zones").ok_or("missing zones schema")?);
    for id in [14u32, 15] {
        let mut row = RowInput::new(())
            .with("id", id)
            .with("name", "hud.fixture.zone")
            .with("label", "hud.fixture.zone")
            .with("zone", "zones/fixture.cszone")
            .with("environment", "environment/fixture.csenv");
        if id == 14 {
            row = row
                .with("minimap", "ui/hud/map.ktx2")
                .with("minimap_label", "hud.fixture.minimap_zone");
        }
        zones.push_row(row);
    }
    let mut sound = TableBuilder::new(tables.get("sound").ok_or("missing sound schema")?);
    for (id, asset) in [(1u32, "audio/alert-a.flac"), (2, "audio/alert-b.flac")] {
        sound.push_row(
            RowInput::new(())
                .with("id", id)
                .with("asset", asset)
                .with("kind", "ui")
                .with("max_instances", 1u8),
        );
    }
    let mut effects = TableBuilder::new(tables.get("effects").ok_or("missing effects schema")?);
    for id in [70u32, 71, 72] {
        effects.push_row(RowInput::new(()).with("id", id));
    }
    Ok(source
        .with("tables/effects.cstbl", effects.finish(&NoResolver)?.bytes())
        .with(MANIFEST_ID, "name = 'test-hud'\nversion = '1.0.0'\nprofile_api = '1.2'\n[parts]\nvalues = ['hud', 'effects']\n")
        .with(registry::ASSET_ID, registry)
        .with(BINDINGS_FILE, BINDINGS)
        .with("profile/hud.toml", hud)
        .with("profile/effects.toml", "[events.level_up]\nids = [70, 71]\nchoice = 'nation'\n")
        .with("strings/en/hud.toml", strings)
        .with("tables/zones.cstbl", zones.finish(&NoResolver)?.bytes())
        .with("tables/sound.cstbl", sound.finish(&NoResolver)?.bytes()))
}

fn window(role: WindowRole, missing: bool) -> LayoutNode {
    use WindowRole::*;
    match role {
        HpBar => {
            let bounds = [15, 12, 215, 112];
            let mut contents = vec![
                node(
                    "area_HPBar",
                    [15, 12, 175, 72],
                    NodeKind::Area {
                        area_kind: AreaKind::Number(0),
                    },
                ),
                progress("progress_hp", [22, 30, 165, 45]),
                progress("Progress_MSP", [22, 50, 165, 64]),
                label("text_level", [140, 13, 171, 25]),
                label("text_id", [20, 13, 140, 25]),
                label("Text_MSP", [50, 51, 110, 64]),
                group(
                    "nearby",
                    [15, 72, 175, 102],
                    vec![
                        label("text_zoneid", [20, 74, 100, 85]),
                        label("text_position", [20, 86, 100, 100]),
                        button("btn_maximize", [146, 78, 169, 98]),
                    ],
                ),
            ];
            if !missing {
                contents.push(label("health_value", [50, 31, 110, 45]));
            }
            for id in [
                "Progress_HP_slow",
                "Progress_HP_drop",
                "Progress_HP_lasting",
                "img_mail_on",
                "img_mail_normal",
            ] {
                let mut inert = node(id, [22, 30, 165, 45], NodeKind::Static);
                inert.hidden = id != "img_mail_normal";
                contents.push(inert);
            }
            let mut result = group("root", bounds, contents);
            result.drag = Some([15, 12, 175, 27]);
            result
        }
        TargetBar => group(
            "root",
            [600, 100, 720, 140],
            vec![
                label("text_target", [600, 100, 697, 116]),
                label("text_level", [700, 100, 720, 116]),
                progress("pro_target", [600, 120, 720, 140]),
                progress("Progress_HP_slow", [600, 120, 720, 140]),
                progress("Progress_HP_drop", [600, 120, 720, 140]),
                progress("Progress_HP_lasting", [600, 120, 720, 140]),
            ],
        ),
        TaskBar => group(
            "root",
            [0, 0, 320, 44],
            vec![
                variant("base_task00", 220, 8),
                variant("base_task01", 200, 12),
                button("btn_change", [0, 20, 24, 43]),
            ],
        ),
        Chat => {
            let rect = [300, 160, 540, 270];
            let mut controls = role
                .canonical_ids()
                .iter()
                .filter(|id| !matches!(**id, "edit0" | "str_Ch" | "text0"))
                .map(|id| node(id, rect, NodeKind::Static))
                .collect::<Vec<_>>();
            controls.push(node(
                "text0",
                [300, 160, 540, 242],
                NodeKind::List {
                    font: font(),
                    row_colour: 0xffffffff,
                },
            ));
            let mut edit = node(
                "edit0",
                [300, 243, 540, 270],
                NodeKind::Entry(Entry {
                    text: text_spec(),
                    password: false,
                    digits: false,
                    multi_line: false,
                    auto_scroll: false,
                    replace_on_first_key: false,
                    max_bytes: 128,
                }),
            );
            edit.children.push(label("str_Ch", [0, 1, 100, 27]));
            controls.push(edit);
            group("root", rect, controls)
        }
        InfoBox => {
            let rect = [300, 300, 540, 430];
            let mut controls = role
                .canonical_ids()
                .iter()
                .filter(|id| **id != "text_message")
                .map(|id| node(id, rect, NodeKind::Static))
                .collect::<Vec<_>>();
            controls.push(node(
                "text_message",
                rect,
                NodeKind::List {
                    font: font(),
                    row_colour: 0xffffffff,
                },
            ));
            group("root", rect, controls)
        }
        Minimap => group(
            "root",
            [4, 4, 164, 134],
            vec![
                image("Img_MiniMap", [0, 0, 160, 130], "ui/hud/placeholder.ktx2"),
                image("Img_MiniMapBackground", [0, 0, 160, 130], "ui/hud/map-frame.ktx2"),
                button("btn_minimize", [140, 6, 162, 25]),
                button("btn_globalmap", [110, 6, 132, 25]),
                map_button("Btn_ZoomIn", [8, 8, 28, 25]),
                map_button("Btn_ZoomOut", [32, 8, 52, 25]),
                label("str_zoneid", [0, 101, 80, 122]),
                label("Text_Position", [80, 101, 155, 122]),
                group("Group_MiniMap", [0, 0, 0, 0], vec![]),
                group("Group_Toggle", [0, 0, 0, 0], vec![]),
                group_slider("scroll_alpha"),
            ],
        ),
        TopNotice => group(
            "root",
            [45, 0, 895, 22],
            vec![
                image("img_left", [0, 0, 10, 22], "ui/hud/notice-left.ktx2"),
                image("img_right", [840, 0, 850, 22], "ui/hud/notice-right.ktx2"),
                label("text_notice", [0, 0, 850, 22]),
            ],
        ),
        _ => {
            let rect = [600, 100, 720, 140];
            group(
                "root",
                rect,
                role.canonical_ids()
                    .iter()
                    .map(|id| node(id, rect, NodeKind::Static))
                    .collect(),
            )
        }
    }
}

fn variant(id: &str, right: i32, edge: i32) -> LayoutNode {
    let mut buttons: Vec<_> = (0..8)
        .map(|index| {
            let x = right + index * 12;
            button(&format!("btn_{index:02}"), [x, 20, x + 10, 42])
        })
        .collect();
    buttons.extend([
        button("btn_powerup", [right, 1, right + 18, 19]),
        button("btn_menu", [right + 20, 1, right + 38, 19]),
        group("base_menu", [right + 40, 1, right + 58, 19], vec![]),
    ]);
    group(
        id,
        [0, 0, 320, 44],
        vec![
            node(
                "img_bg",
                [edge, 0, right, 18],
                NodeKind::Image {
                    texture: None,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    animated: false,
                    fps: 0.0,
                },
            ),
            progress("xp_fill", [edge, 0, right, 7]),
            label("str_exp", [40, 7, 73, 21]),
            label("str_usernotice", [edge + 4, 24, right, 42]),
            group("base_right", [right, 0, 320, 44], buttons),
        ],
    )
}

fn layout(root: LayoutNode) -> Layout {
    Layout {
        format: layout::FORMAT_VERSION,
        design_size: [800, 600],
        root,
    }
}

fn group(id: &str, rect: Rect, mut children: Vec<LayoutNode>) -> LayoutNode {
    let [x, y, _, _] = rect;
    for child in &mut children {
        let [l, t, r, b] = child.rect;
        child.rect = [l - x, t - y, r - x, b - y];
    }
    let mut group = node(
        id,
        rect,
        NodeKind::Window {
            styles: Vec::<WindowStyle>::new(),
        },
    );
    group.children = children;
    group
}

fn progress(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Progress {
            direction: Default::default(),
        },
    )
}

fn image(id: &str, rect: Rect, texture: &str) -> LayoutNode {
    node(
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

fn map_button(id: &str, rect: Rect) -> LayoutNode {
    let mut button = button(id, rect);
    button
        .children
        .push(image("normal", [0, 0, 20, 17], "ui/hud/map-button.ktx2"));
    button
}

fn group_slider(id: &str) -> LayoutNode {
    let mut slider = node(id, [8, 78, 108, 98], NodeKind::Slider { vertical: false });
    let mut thumb = image("thumb", [0, 0, 10, 20], "ui/hud/map-slider.ktx2");
    thumb.role = 1;
    slider.children.push(thumb);
    slider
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

fn label(id: &str, rect: Rect) -> LayoutNode {
    node(id, rect, NodeKind::Text(text_spec()))
}

fn font() -> Font {
    Font {
        role: "ui".into(),
        size: 12.0,
        bold: false,
        italic: false,
    }
}

fn text_spec() -> Text {
    Text {
        font: font(),
        colour: 0xffffffff,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    }
}

fn node(id: &str, rect: Rect, kind: NodeKind) -> LayoutNode {
    LayoutNode {
        kind,
        id: id.into(),
        rect,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: vec![],
    }
}
