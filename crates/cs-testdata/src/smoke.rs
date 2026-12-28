//! Original, deterministic assets for the T-TST-03 playtest fixture.

mod two_players;

pub use two_players::{DUO_CLAN, DUO_HERB, generate_two_players};

use std::{collections::BTreeMap, fmt::Write as _, path::Path};

use cs_formats::{
    character::{
        clips::{self, Clip, ClipTable},
        descriptor,
    },
    layout::{self, AreaKind, Entry, Font, LayoutNode, NodeKind, Rect},
    texture::{
        self, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
        WriteTexture,
    },
};
use cs_profile::{
    ProfileSource,
    engine::{
        controls::{BINDINGS_FILE, CONTROLS_FILE},
        front::SCREENS_FILE,
    },
};

pub const BINDINGS: &str = "profile/entities/bindings.toml";
pub const STRIKE_RULE: &str = "profile/rules/smoke.luau";
pub const SPEED_SKILL: &str = "tables/skills.toml";
pub const SPEED_EFFECT: &str = "tables/skill_effects.toml";
pub const STATS: &str = "tables/stats.toml";
pub const ICON_SETTINGS: &str = "profile/ui/items.toml";
pub const ZONE_FILE: &str = "zones/synthetic.cszsrv";
pub const CREATION: &str = "tables/creation.toml";
const HERO: &str = "characters/hero/hero.cschr";
/// The players' look: the hero without its collision part (Q-2476).
const PLAYER_LOOK: &str = "characters/hero/player.cschr";
const TASKBAR: &str = "
taskbar.buttons=[
    {control='btn_globalmap',action='window',arg='world_map'},
    {control='btn_00',action='window',arg='inventory'},
    {control='btn_minimap',action='window',arg='minimap'},
    {control='btn_hotkey',action='window_open',arg='command_list'},
    {control='btn_clan',action='window',arg='clan'},
    {control='btn_01',action='exit'},
]
[windows.hp_bar]
ids={text_hp='health_value',group_minimap='nearby'}
[windows.task_bar]
ids={btn_globalmap='btn_02',btn_clan='btn_03',btn_minimap='btn_04',btn_hotkey='btn_05',progress_exp='xp_fill'}
";

/// TST-042A: the profile settings document of the playtest release. Its first window is windowed at a size other
/// than 1024 x 768, so the bottom bar check runs at two sizes.
pub const SETTINGS: &str = "[defaults]\n'video.window_mode' = 'windowed'\n'video.resolution' = [1280, 720]\n";

#[derive(Debug)]
pub enum DropScenario {
    Never,
    Retry,
}

pub fn generate(folder: &Path) -> Result<(), Box<dyn std::error::Error>> {
    generate_fixture(folder, None)
}

pub fn generate_with_drops(folder: &Path, scenario: DropScenario) -> Result<(), Box<dyn std::error::Error>> {
    generate_fixture(folder, Some(scenario))
}

fn generate_fixture(folder: &Path, drops: Option<DropScenario>) -> Result<(), Box<dyn std::error::Error>> {
    crate::write_files(folder, fixture_files(drops)?)?;
    Ok(())
}

/// Every file of the playtest fixture, keyed by package-relative path.
pub(crate) fn fixture_files(
    drops: Option<DropScenario>,
) -> Result<BTreeMap<String, Vec<u8>>, Box<dyn std::error::Error>> {
    let mut files = crate::build_files()?;
    let hud = crate::hud::source(TASKBAR, false)?;
    for id in hud.list("")? {
        if id.starts_with("ui/") || id.starts_with("audio/") || id.starts_with("strings/") {
            files.insert(id.clone(), hud.read(&id, usize::MAX)?);
        }
    }
    let mut art = std::collections::BTreeSet::new();
    for (id, bytes) in &files {
        if id.ends_with(".cslayout") {
            layout_textures(&layout::read(bytes)?.root, &mut art);
        }
    }
    let swatch = files
        .get("textures/rgba8_nomips.ktx2")
        .ok_or("missing synthetic texture")?
        .clone();
    for texture in art {
        files.entry(texture).or_insert_with(|| swatch.clone());
    }
    let registry = hud.read(layout::registry::ASSET_ID, usize::MAX)?;
    let mut registry = String::from_utf8(registry)?;
    // Keep the HUD windows exercised by this release. Other UI fixtures register their own windows.
    const HUD: &[&str] = &[
        "hp_bar",
        "task_bar",
        "task_bar_sub",
        "buff_bar",
        "target_bar",
        "chat",
        "info_box",
        "top_notice",
        "minimap",
        "world_map",
        "hotkeys",
        "skills",
        "inventory",
        "command_list",
        "status",
    ];
    let mut keep = true;
    registry = registry
        .lines()
        .filter(|line| {
            if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
                keep = !files.contains_key(&format!("ui/hud/{name}.cslayout")) || HUD.contains(&name);
            }
            keep
        })
        .collect::<Vec<_>>()
        .join("\n");
    registry.push('\n');

    // The HUD fixture uses static stand-ins for controls its own tests do not operate.
    let hp_layers = ["Progress_HP_slow", "Progress_HP_drop", "Progress_HP_lasting"].map(|id| {
        (
            "hp_bar",
            id,
            NodeKind::Progress {
                direction: Default::default(),
            },
        )
    });
    let panels = [
        ("chat", "base_area"),
        ("chat", "base_chat"),
        ("chat", "base_option"),
        ("info_box", "base_area"),
        ("info_box", "base_msgwnd"),
        ("info_box", "base_option"),
    ]
    .map(|(window, id)| (window, id, NodeKind::Window { styles: vec![] }));
    for (name, control, kind) in [
        ("hp_bar", "img_mail_normal", blank_image()),
        ("hp_bar", "img_mail_on", blank_image()),
        ("task_bar_sub", "base_head", NodeKind::Window { styles: vec![] }),
        ("task_bar_sub", "img_head_strip", blank_image()),
        ("buff_bar", "img_bar", blank_image()),
        ("chat", "base_filter", NodeKind::Window { styles: vec![] }),
        ("chat", "btn_chat_lock", button("unused", [0; 4]).kind),
        ("chat", "btn_filter", button("unused", [0; 4]).kind),
        ("chat", "btn_option", button("unused", [0; 4]).kind),
        ("chat", "img_sizechange", blank_image()),
        ("chat", "scroll", NodeKind::Scrollbar { vertical: true }),
        ("info_box", "btn_msgwnd_lock", button("unused", [0; 4]).kind),
        ("info_box", "btn_option", button("unused", [0; 4]).kind),
        ("info_box", "img_sizechange", blank_image()),
        ("info_box", "scroll", NodeKind::Scrollbar { vertical: true }),
    ]
    .into_iter()
    .chain(hp_layers)
    .chain(panels)
    {
        let id = format!("ui/hud/{name}.cslayout");
        let mut authored = layout::read(files.get(&id).ok_or("missing smoke HUD layout")?)?;
        let placeholder = node(control, [0; 4], kind);
        if let Some(child) = authored
            .root
            .children
            .iter_mut()
            .find(|child| child.id == control)
        {
            *child = placeholder;
        } else {
            authored.root.children.push(placeholder);
        }
        files.insert(id, layout::write(&authored)?.into_bytes());
    }
    let id = "ui/hud/minimap.cslayout";
    let mut minimap = layout::read(files.get(id).ok_or("missing smoke minimap layout")?)?;
    minimap.root.children.extend([
        area("area_notes", [0; 4], "notes"),
        panel("grp_note_tip", vec![label("txt_note")]),
    ]);
    files.insert(id.into(), layout::write(&minimap)?.into_bytes());

    let id = "ui/message.cslayout";
    let mut message = layout::read(files.get(id).ok_or("missing smoke message box layout")?)?;
    message.root.children.push(button("cancel", [0; 4]));
    files.insert(id.into(), layout::write(&message)?.into_bytes());

    // Keep the HUD registry placement for windows whose layouts the smoke fixture replaces.
    for (name, rect, nodes) in layouts() {
        let asset = format!("ui/smoke/{name}.cslayout");
        if matches!(
            name,
            "inventory" | "skills" | "hotkeys" | "world_map" | "command_list" | "status"
        ) {
            registry = registry.replace(&format!("ui/hud/{name}.cslayout"), &asset);
        } else if name == "quest_popup" {
            // The helper popup sits above other windows and never takes focus, as real profiles style it.
            writeln!(
                registry,
                "[{name}]\nlayout = {asset:?}\nplace = 'centre'\nstyles = ['always_on_top', 'never_focus']"
            )?;
        } else {
            writeln!(registry, "[{name}]\nlayout = {asset:?}\nplace = 'centre'")?;
        }
        files.insert(
            asset,
            layout::write(&layout::Layout {
                format: layout::FORMAT_VERSION,
                design_size: [1024, 768],
                root: LayoutNode {
                    children: nodes,
                    ..node(name, rect, NodeKind::Window { styles: vec![] })
                },
            })?
            .into_bytes(),
        );
    }
    registry = registry.replace("[hotkeys]\nlayout = \"ui/smoke/hotkeys.cslayout\"",
        "[hotkeys]\nlayout = \"ui/smoke/hotkeys.cslayout\"\nplace = {anchor={edge='top-right'}}\nstyles = ['never_focus']");
    // Slide the slots across the cursor during opening, underneath the level-up popup when it is shown.
    registry = registry.replace(
        "[skills]\nlayout = \"ui/smoke/skills.cslayout\"",
        "[skills]\nlayout = \"ui/smoke/skills.cslayout\"\nplace = {centre={offset=[130,0]}}\nstyles = ['never_focus']\nslide = {from='right',speed=840,min_step=28}",
    );
    registry = registry.replace(
        "[world_map]\nlayout = \"ui/smoke/world_map.cslayout\"",
        "[world_map]\nlayout = \"ui/smoke/world_map.cslayout\"\nstyles = ['hides_others']",
    );
    put(&mut files, layout::registry::ASSET_ID, &registry);
    let manifest = "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','front','hud','skills','controls','combat','quests_party_ui']\nrules=['derive_stats','damage']\n";
    put(&mut files, "profile/profile.toml", manifest);
    put(
        &mut files,
        "profile/ui/quests_party.toml",
        "[nqp.windows.task_bar]\nsearch=['base_task00/base_right','base_task01/base_right']\n",
    );
    put(
        &mut files,
        "profile/front/front.toml",
        "nation_select='never'\n[characters]\nslots=1\n[world_list]\nmax_groups=4\n",
    );
    let mut screens = SCREENS.to_owned();
    for n in 1..=12 {
        writeln!(screens, "'gauge.{n}'='entry/gauge_{n}'")?;
    }
    put(&mut files, SCREENS_FILE, &screens);
    put(&mut files, "profile/hud.toml", TASKBAR);
    put(&mut files, cs_profile::engine::settings::FILE, SETTINGS);
    put(
        &mut files,
        CONTROLS_FILE,
        "[move]\nwalk_speed=1.5\nrun_speed=3.0\n",
    );
    put(&mut files, BINDINGS_FILE, INPUT);
    put(
        &mut files,
        ICON_SETTINGS,
        "iwn.icon_uv=[0.0,0.0,0.703125,0.703125]\n",
    );
    put(&mut files, "profile/skills.toml", SKILL_UI);
    put(&mut files, "profile/combat.toml", "reach_slack=1.25\n");
    put(
        &mut files,
        STRIKE_RULE,
        r#"return {
    derive_stats = function()
        return { hp_max = 100, mp_max = 20, attack_reach = 3.5, attack_interval = 0.4,
                 values = { move_speed = 100 } }
    end,
    damage = function()
        return { hp = 5, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 }
    end,
}
"#,
    );
    let mut bindings = String::new();
    for (action, clip) in [
        ("idle", "idle"),
        ("walk", "walk"),
        ("run", "run"),
        ("attack", "attack"),
        ("hit", "upper_salute"),
        ("die", "pose_rest"),
        ("cast_start", "upper_wave"),
    ] {
        writeln!(
            bindings,
            "[[binding]]\nkind=['player','monster']\naction={action:?}\nclips=[{clip:?}]"
        )?;
    }
    put(&mut files, BINDINGS, &bindings);
    let clips_id = "characters/hero/hero.csclips";
    let mut clips = clips::parse(files.get(clips_id).ok_or("missing synthetic clip table")?)?
        .clips()
        .to_vec();
    clips.push(Clip::new("run", 30.0, 60.0));
    put(&mut files, clips_id, &ClipTable::new(clips)?.to_toml());
    for (path, data) in TABLES {
        put(&mut files, path, data);
    }
    // Q-2476: the players' look has no collision part, as player looks have none; the monster's look keeps the hero's.
    let mut player = descriptor::parse(files.get(HERO).ok_or("missing synthetic hero")?)?;
    player.collision = None;
    let player = player.to_toml();
    descriptor::validate(player.as_bytes())?;
    put(&mut files, PLAYER_LOOK, &player);
    let zones_id = "tables/zones.toml";
    let zones = std::str::from_utf8(files.get(zones_id).ok_or("missing synthetic zones")?)?.replacen(
        "server = \"zones/synthetic.cszsrv\"",
        "server = \"zones/synthetic.cszsrv\"\nminimap = \"ui/hud/map.ktx2\"",
        1,
    );
    put(&mut files, zones_id, &zones);
    files.insert("ui/hud/map.ktx2".into(), swatch);
    let items_id = "tables/items.toml";
    let items = std::str::from_utf8(files.get(items_id).ok_or("missing synthetic items")?)?.replace(
        "weight = 3500",
        "weight = 3500\nreach = 3.5\nattack_interval = 0.4\nicon = 'textures/smoke-icon.ktx2'",
    );
    put(&mut files, items_id, &items);
    for group in ["playtest", "item", "zone"] {
        let prefix = format!("'{group}.");
        let group_strings = STRINGS
            .lines()
            .filter(|line| line.starts_with(&prefix))
            .collect::<Vec<_>>()
            .join("\n");
        put(&mut files, &format!("strings/en/{group}.toml"), &group_strings);
    }
    put(
        &mut files,
        "strings/en/items.toml",
        "'items.cannot_equip'='Cannot equip this item.'
'items.destroy_confirm'='Destroy this item?'
'items.count.quantity'='Quantity'
",
    );
    // SKC-090: a profile with a skills file supplies the class offer in its default language.
    put(
        &mut files,
        "strings/en/skills.toml",
        "'skills.class.offer'='Change class?'\n",
    );
    put(
        &mut files,
        "profile/front/scenes/smoke.toml",
        "[[slots]]\nindex=0\nposition=[0,0,0]\nheading=0.55\ncreate_heading=0.55\nspot_from=[0,3,3]\n[clips]\nwaiting='idle'\nin_view='idle'\nchosen='upper_salute'\n",
    );
    put(&mut files, ZONE_FILE, ZONE);
    if let Some(scenario) = drops {
        configure_drops(&mut files, scenario)?;
    }
    // Leave room for the movement samples and a spawn more than 40 m beyond them.
    let terrain_id = "terrain/synthetic.terrain.toml";
    let terrain = std::str::from_utf8(files.get(terrain_id).ok_or("missing terrain recipe")?)?
        .replace("cell_size = 1.0", "cell_size = 3.0");
    put(&mut files, terrain_id, &terrain);
    files.insert("world-inputs/height.f32".into(), vec![0; 33 * 33 * 4]);
    files.insert("textures/smoke-icon.ktx2".into(), icon()?);
    Ok(files)
}

fn configure_drops(
    files: &mut BTreeMap<String, Vec<u8>>,
    scenario: DropScenario,
) -> Result<(), std::fmt::Error> {
    let mut zone = ZONE.to_owned();
    let mut templates = MONSTER.to_owned();
    let mut combat = String::from("[[row]]\nid=1\naggression='peaceful'\nhp_max=10\ndrop_table=1\n");
    let mut tables = String::from("[[row]]\nid=1\n");
    let mut entries = String::from("[[row]]\ntable=1\nindex=0\nkind='item'\nvalue=1001\nchance=0\n");
    match scenario {
        DropScenario::Never => {
            for z in 79..=82 {
                writeln!(
                    zone,
                    "[[spawn]]\ntemplate=1\nposition=[40,0,{z}]\nrespawn_mode='never'"
                )?;
            }
        }
        DropScenario::Retry => {
            zone.push_str("[[spawn]]\ntemplate=2\nposition=[40,0,82]\nrespawn_mode='never'\n");
            templates.push_str(&MONSTER.replace("id=1", "id=2"));
            combat.push_str("[[row]]\nid=2\naggression='peaceful'\nhp_max=10\ndrop_table=2\n");
            tables.push_str("[[row]]\nid=2\n");
            entries.push_str("[[row]]\ntable=2\nindex=0\nkind='item'\nvalue=1001\nchance=1000000\n");
        }
    }
    put(files, ZONE_FILE, &zone);
    put(files, "tables/npc_templates.toml", &templates);
    put(files, "tables/npc_combat.toml", &combat);
    put(files, "tables/drop_tables.toml", &tables);
    put(files, "tables/drop_entries.toml", &entries);
    Ok(())
}

fn put(files: &mut BTreeMap<String, Vec<u8>>, id: &str, text: &str) {
    files.insert(id.to_owned(), text.as_bytes().to_vec());
}

fn layout_textures(node: &LayoutNode, assets: &mut std::collections::BTreeSet<String>) {
    if let NodeKind::Image {
        texture: Some(texture),
        ..
    } = &node.kind
    {
        assets.insert(texture.clone());
    }
    for child in &node.children {
        layout_textures(child, assets);
    }
}

fn node(id: &str, rect: Rect, kind: NodeKind) -> LayoutNode {
    LayoutNode {
        id: id.into(),
        rect,
        kind,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: Vec::new(),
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

fn area(id: &str, rect: Rect, kind: &str) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Area {
            area_kind: AreaKind::Name(kind.into()),
        },
    )
}

fn fixture_font() -> Font {
    Font {
        role: "ui".into(),
        size: 16.0,
        bold: false,
        italic: false,
    }
}

fn text_style() -> layout::Text {
    layout::Text {
        font: fixture_font(),
        colour: u32::MAX,
        text: None,
        line_spacing: 0,
        single_line: true,
        align: Default::default(),
        valign: Default::default(),
        shadow: false,
    }
}

fn entry(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::Entry(Entry {
            text: text_style(),
            password: false,
            digits: false,
            multi_line: false,
            auto_scroll: false,
            replace_on_first_key: false,
            max_bytes: 20,
        }),
    )
}

fn label(id: &str) -> LayoutNode {
    node(id, [0; 4], NodeKind::Text(text_style()))
}

fn list(id: &str, rect: Rect) -> LayoutNode {
    node(
        id,
        rect,
        NodeKind::List {
            font: fixture_font(),
            row_colour: u32::MAX,
        },
    )
}

fn blank_image() -> NodeKind {
    NodeKind::Image {
        texture: None,
        uv: [0.0; 4],
        animated: false,
        fps: 0.0,
    }
}

fn panel(id: &str, children: Vec<LayoutNode>) -> LayoutNode {
    LayoutNode {
        children,
        hidden: true,
        ..node(id, [0; 4], NodeKind::Window { styles: vec![] })
    }
}

fn world_map_controls() -> Vec<LayoutNode> {
    vec![
        // The task-bar map attempt exercises closing by Escape.
        button("btn_close", [0; 4]),
        label("txt_page"),
        button("btn_page_list", [0; 4]),
        panel("grp_page_list", vec![list("list_pages", [0; 4])]),
        button("btn_finder", [0; 4]),
        label("txt_finder"),
        panel(
            "grp_finder",
            vec![node("scroll", [0; 4], NodeKind::Scrollbar { vertical: true })],
        ),
        area("area_notes", [0; 4], "notes"),
        panel(
            "grp_note_edit",
            vec![
                entry("edit_note", [0; 4]),
                button("btn_kind", [0; 4]),
                button("btn_save", [0; 4]),
                button("btn_revise", [0; 4]),
                button("btn_send", [0; 4]),
                button("btn_cancel", [0; 4]),
                button("btn_delete", [0; 4]),
                button("btn_close_edit", [0; 4]),
            ],
        ),
        panel("grp_kind", vec![]),
        panel("grp_note_tip", vec![label("txt_note")]),
        panel("grp_msg", vec![label("txt_msg"), button("btn_msg_ok", [0; 4])]),
    ]
}

fn clan_controls() -> Vec<LayoutNode> {
    let mut controls = vec![
        label("Text_ClansName"),
        label("Text_clan_Duty"),
        label("Text_clan_MemberCount"),
        label("Text_ClansGrade"),
        list("List_clan_Grade", [4, 28, 26, 98]),
        list("List_clan_ChrID", [26, 28, 88, 98]),
        list("List_clan_Level", [88, 28, 110, 98]),
        list("List_clan_Job", [110, 28, 146, 98]),
        node(
            "scrollbar_list",
            [146, 28, 156, 98],
            NodeKind::Scrollbar { vertical: true },
        ),
        button("btn_clan_refresh", [4, 105, 44, 133]),
    ];
    controls.extend(
        [
            "btn_clan_admit",
            "Btn_clan_Appoint",
            "Btn_clan_Remove",
            "btn_clan_whisper",
            "btn_Clan_party",
            "Btn_clan_transfer",
        ]
        .map(|id| button(id, [0; 4])),
    );
    controls
}

fn layouts() -> Vec<(&'static str, Rect, Vec<LayoutNode>)> {
    vec![
        (
            "character_select",
            [0, 0, 200, 45],
            vec![
                button("start", [4, 5, 93, 42]),
                button("create", [100, 5, 195, 42]),
            ],
        ),
        (
            "character_create",
            [0, 0, 260, 200],
            vec![
                button("race_1", [10, 10, 90, 47]),
                button("race_2", [100, 10, 180, 47]),
                button("class_1", [10, 55, 90, 92]),
                entry("name", [10, 110, 165, 143]),
                button("create", [10, 155, 90, 192]),
            ],
        ),
        (
            "skills",
            [0, 0, 180, 100],
            vec![
                area("slot_0", [10, 10, 48, 48], "skills"),
                button("close", [125, 60, 170, 90]),
                button("prev", [52, 60, 70, 90]),
                button("next", [75, 60, 93, 90]),
                label("points_free"),
                label("page_points_1"),
                button("spend_1", [0; 4]),
                button("tab_0", [0; 4]),
                label("page_number"),
                label("slot_name_0"),
                label("tip_0"),
            ],
        ),
        (
            "quest_popup",
            [0, 0, 580, 367],
            vec![
                node("img_npc", [0; 4], blank_image()),
                label("txt_talk"),
                label("txt_talk_ext"),
                button("btn_0", [0; 4]),
                button("btn_1", [0; 4]),
            ],
        ),
        ("world_map", [0, 0, 1024, 770], world_map_controls()),
        (
            "command_list",
            [740, 99, 920, 209],
            vec![
                button("btn_close", [124, 10, 170, 38]),
                list("list_categories", [4, 44, 64, 105]),
                list("list_commands", [68, 44, 176, 105]),
            ],
        ),
        (
            "status",
            [0, 0, 160, 140],
            vec![
                button("btn_close", [0; 4]),
                button("btn_clan", [4, 4, 44, 24]),
                node("btn_clan_active", [4, 4, 44, 24], blank_image()),
            ],
        ),
        ("clan", [0, 0, 160, 140], clan_controls()),
        (
            "familiar",
            [0, 0, 180, 100],
            [
                "btn_state",
                "btn_items",
                "btn_skills",
                "btn_state_active",
                "btn_items_active",
                "btn_skills_active",
                "btn_close",
            ]
            .into_iter()
            .map(|id| button(id, [0; 4]))
            .collect(),
        ),
        (
            "hotkeys",
            [0, 0, 55, 55],
            vec![area("slot_0", [4, 4, 50, 50], "hotkey"), label("page")],
        ),
        (
            "inventory",
            [0, 0, 180, 145],
            vec![
                area("inv_worn_0", [10, 20, 54, 64], "items_worn"),
                area("area_char", [65, 9, 170, 135], "preview"),
                label("0"),
                label("text_weight"),
                label("text_gold"),
                area("area_samma", [0; 4], "fixture_extra"),
                button("btn_gold", [0; 4]),
                button("btn_close", [0; 4]),
                button("btn_open_cos", [0; 4]),
                button("btn_close_cos", [0; 4]),
                panel("base_cos", vec![]),
                panel(
                    "base_bag",
                    vec![
                        label("string_Bag"),
                        button("btn_bag_ok", [0; 4]),
                        button("btn_bag_cancel", [0; 4]),
                    ],
                ),
                node("img_Destroy_top", [0; 4], blank_image()),
                node("img_Destroy_middle", [0; 4], blank_image()),
                node("img_Destroy_bottom", [0; 4], blank_image()),
                node("img_hide", [0; 4], blank_image()),
                label("string_Destroy"),
                button("btn_Destroy_ok", [0; 4]),
                button("btn_Destroy_cancel", [0; 4]),
            ],
        ),
    ]
}

fn icon() -> Result<Vec<u8>, texture::Error> {
    let pixels: Vec<_> = (0..64)
        .flat_map(|y| {
            (0..64).flat_map(move |x| {
                if x < 45 && y < 45 {
                    [224, 153, 83, 255]
                } else {
                    [0; 4]
                }
            })
        })
        .collect();
    texture::write(&WriteTexture {
        info: TextureInfo {
            width: 64,
            height: 64,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&pixels],
        global_data: &[],
    })
}

const INPUT: &str = "
[[bind]]
action='move_forward'
keys=['KeyW']
[[bind]]
action='toggle_run'
keys=['KeyT']
[[bind]]
action='target_nearest_enemy'
keys=['KeyZ']
[[bind]]
action='auto_attack'
keys=['KeyR']
[[bind]]
action='window:skills'
keys=['KeyK']
[[bind]]
action='window:inventory'
keys=['KeyI']
[[bind]]
action='hotkey:1'
keys=['Digit1']
[[bind]]
action='hud.minimap'
keys=['KeyN']
[[bind]]
action='hud.world_map'
keys=['KeyM']
[[bind]]
action='window:familiar'
keys=['KeyF']
";

// Map the controls present in these small layouts and mark the omitted roles as unused.
const SCREENS: &str = "
[character_select]
delete=''
back=''
exit=''
left=''
right=''
name=''
level=''
class=''

[character_create]
race_group=''
class_group=''
'race_button.{race}'='race_{race}'
'class_button.{slot}'='class_{slot}'
'class_disabled.{slot}'=''
name='name'
create='create'
description=''
points=''
cancel=''
face_prev=''
face_next=''
hair_prev=''
hair_next=''

[world_entry]
'gauge.{n}'=''
";

const SKILL_UI: &str = "
[window]
slots=1
slot_area_kind='skills'
[hotkeys.window]
layouts=[{slots=['slot_0'],icons=[],names=[],counts=[],page='page'}]
";

const ZONE: &str = "
format=1
start={position=[40,0,8],heading=0}
[[spawn]]
template=1
area={rect=[39.9,77.9,40.1,78.1]}
respawn_mode='never'
";

const MONSTER: &str = "[[row]]\nid=1\nkind='monster'\nname='playtest.monster'\nlook=1\nnation=2\n";

const STRINGS: &str = "
'zone.synthetic.name'='Practice field'
'zone.synthetic.label'='Field'
'zone.synthetic.minimap_label'='Training grounds'
'zone.synthetic_second.name'='Second practice field'
'zone.synthetic_second.label'='Second field'
'item.synthetic_blade'='Practice blade'
'item.simple_cloak'='Practice cloak'
'item.cloth_mantle'='Practice mantle'
'playtest.nation'='Field crew'
'playtest.race_a'='Field runner'
'playtest.race_b'='Field keeper'
'playtest.class'='Apprentice'
'playtest.monster'='Practice creature'
'playtest.speed'='Quick step'
";

const TABLES: &[(&str, &str)] = &[
    (
        "tables/nations.toml",
        "[[row]]\nid=1\nname='playtest.nation'\nselect_scene='profile/front/scenes/smoke.toml'",
    ),
    (
        "tables/races.toml",
        "
[[row]]
id=1
nation=1
name='playtest.race_a'
select_character='characters/hero/player.cschr'
default_class=1
looks=2
[[row]]
id=2
nation=1
name='playtest.race_b'
select_character='characters/hero/player.cschr'
default_class=1
looks=2",
    ),
    (
        "tables/classes.toml",
        "[[row]]\nid=1\nname='playtest.class'\ncreate_slot=1\n[[row]]\nid=2\nname='playtest.class'",
    ),
    (
        CREATION,
        "
[[row]]
id=1
race=1
class=1
right_hand=1001
left_hand=0
base=[]
points=0
parts=[]
[[row]]
id=2
race=2
class=1
right_hand=1001
left_hand=0
base=[]
points=0
parts=[]",
    ),
    (
        "tables/looks.toml",
        "[[row]]\nid=1\ncharacter='characters/hero/hero.cschr'\n[[row]]\nid=2\ncharacter='characters/hero/player.cschr'",
    ),
    ("tables/npc_templates.toml", MONSTER),
    (
        "tables/npc_combat.toml",
        "[[row]]\nid=1\naggression='peaceful'\nhp_max=10\nmoney_min=2\nmoney_max=2",
    ),
    (
        STATS,
        "[[row]]\nid=1\nkey='move_speed'\n[[row]]\nid=2\nkey='free_skill_points'",
    ),
    ("tables/levels.toml", "[[row]]\nlevel=1\nexperience=100"),
    (
        "tables/helper_messages.toml",
        "[[row]]\nid=1\nevent='level_up'\nspeaker='popup'\ntext='playtest.speed'\ntime=30.0\npriority=1",
    ),
    (
        "tables/skill_trees.toml",
        "[[row]]\nid=1\nbutton=0\nlabel='playtest.speed'",
    ),
    (
        "tables/skill_pages.toml",
        "[[row]]\nid=3\nkey='practice'\nclasses=[2]",
    ),
    (
        SPEED_SKILL,
        "
[[row]]
id=1
tree=1
classes=[2]
page=3
required=1
name='playtest.speed'
icon='textures/rgba8_nomips.ktx2'
aim='self'
affects='self'
range_mode='unlimited'
cast_time=0.8
cast_action='cast_start'",
    ),
    (
        "tables/statuses.toml",
        "[[row]]\nid=1\nkey='practice_speed'\nshown=false\n[[row]]\nid=2\nkey='practice_hold'\nshown=false\nstates=['rooted']",
    ),
    (
        SPEED_EFFECT,
        "
[[row]]
skill=1
order=0
kind='status'
status=1
duration=30
mods=[{value='move_speed',add=0,percent=150}]
[[row]]
skill=1
order=1
kind='status'
status=2
duration=0.75",
    ),
];
