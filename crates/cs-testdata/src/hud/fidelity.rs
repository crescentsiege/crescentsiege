use super::*;
use cs_formats::layout::TextValue;

const CHAT: &str = r#"
chat.channels = [
  {name='say',receive=['say'],send='say',button='btn_normal'},
  {name='clan',receive=['clan'],send='clan',button='btn_clan'},
]
"#;

const HOTKEYS: &str = r#"
[hotkeys.window]
start_layout = 1
layout_button = 'btn_change'
layouts = [
  {group='portrait',slots=['slot'],icons=[],names=[],counts=[],page='page'},
  {group='landscape',slots=['slot'],icons=[],names=[],counts=[],page='page'},
]
"#;

pub fn source() -> Result<MemorySource, Box<dyn std::error::Error>> {
    let hud = HUD.replace(
        "{ control = \"btn_05\", action = \"emote\", arg = 9, off_zones = [14] }",
        "{ control = \"btn_05\", action = \"window\", arg = \"status\" }",
    );
    let mut source = source_with_strings(
        &format!("{CHAT}\n{hud}"),
        false,
        r#"
"hud.fixture.status_name" = "{name}"
"hud.fixture.clan" = "Clan"
"hud.fixture.knights" = "Order"
"#,
    )?;
    source.insert(
        MANIFEST_ID,
        "name='test-hud-fidelity'\nversion='1.0.0'\nprofile_api='1.4'\n[parts]\nvalues=['hud','effects','skills']\n",
    );
    source.insert(
        "fonts/hud-fixture.ttf",
        include_bytes!("../../fixtures/captures/regular.ttf").as_slice(),
    );
    let mut registry = String::from_utf8(source.read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)?)?;
    for (name, fields) in [
        (
            "hotkeys",
            "place = {anchor={edge='top',offset=[50,0],after='task_bar'}}\nsave_position=true",
        ),
        ("chat", "place = {anchor={edge='top-left',after='task_bar'}}"),
        (
            "status",
            "place={anchor={edge='top-left',offset=[0,90]}}\nslide={from='left',speed=1200,min_step=2}",
        ),
        (
            "status_page",
            "place={anchor={edge='bottom-left',offset=[0,-70],after='status'}}",
        ),
        (
            "second_page",
            "place={anchor={edge='bottom-left',offset=[0,-70],after='status'}}",
        ),
        (
            "third_page",
            "place={anchor={edge='bottom-left',offset=[0,-70],after='status'}}",
        ),
    ] {
        let header = format!("\n[{name}]\n");
        if let Some(start) = registry.find(&header) {
            let body = start + header.len();
            let end = registry
                .get(body..)
                .and_then(|rest| rest.find("\n["))
                .map_or(registry.len(), |end| body + end);
            registry.replace_range(start..end, "");
        }
        writeln!(registry, "{header}layout='ui/hud/{name}.cslayout'\n{fields}")?;
    }
    source.insert(registry::ASSET_ID, registry);
    source.insert("profile/skills.toml", HOTKEYS);
    source.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy this item?"
"items.count.quantity" = "Quantity"
"#,
    );
    source.insert(
        "profile/ui/items.toml",
        r#"
[iwn.status]
tabs = [
  {control='character',active='character_active',window='status_page'},
  {control='fellowship',window='second_page'},
  {control='contacts',window='third_page'},
]
lines = [
  {control='player_name',text='hud.fixture.status_name'},
  {control='stat_value',text=[{when='false',text='hud.fixture.status_name'}]},
  {control='missing_value',text='hud.fixture.missing_value'},
]
"#,
    );
    source.insert(
        BINDINGS_FILE,
        format!("{BINDINGS}\n[[bind]]\naction='window:status'\nkeys=['KeyU']"),
    );
    let bar_group = |name, asset, bar, slot| {
        group(
            name,
            bar,
            vec![
                image("back", bar, asset),
                button("btn_change", [0, 0, 16, 12]),
                label("page", [16, 0, 36, 12]),
                node(
                    "slot",
                    slot,
                    NodeKind::Area {
                        area_kind: AreaKind::Number(8),
                    },
                ),
            ],
        )
    };
    let mut hotkeys = group(
        "root",
        [0, 0, 380, 337],
        vec![
            bar_group(
                "portrait",
                "ui/hud/hotkey-portrait.ktx2",
                [0, 0, 34, 310],
                [0, 38, 32, 70],
            ),
            bar_group(
                "landscape",
                "ui/hud/hotkey-landscape.ktx2",
                [0, 0, 328, 34],
                [38, 0, 70, 32],
            ),
        ],
    );
    hotkeys.drag = Some([0, 15, 36, 34]);
    let mut chat = window(WindowRole::Chat, false);
    chat.children
        .push(image("frame", [0, 0, 240, 110], "ui/hud/chat-frame.ktx2"));
    chat.children.extend([
        chat_button("btn_normal", [0, 30, 40, 49], None),
        chat_button("btn_clan", [42, 30, 82, 49], Some("hud.fixture.clan")),
        chat_button("btn_knights", [42, 30, 82, 49], Some("hud.fixture.knights")),
    ]);
    let mut hp = window(WindowRole::HpBar, false);
    hp.children
        .retain(|node| !matches!(node.id.as_str(), "img_mail_normal" | "img_mail_on"));
    hp.children.extend([
        image("img_mail_normal", [140, 50, 155, 66], "ui/hud/mail-normal.ktx2"),
        image("img_mail_on", [140, 50, 155, 66], "ui/hud/mail-unread.ktx2"),
    ]);
    for (name, root) in [
        ("hotkeys", hotkeys),
        ("chat", chat),
        ("hp_bar", hp),
        (
            "status",
            group(
                "root",
                [0, 0, 200, 110],
                vec![
                    image("frame", [0, 0, 200, 110], "ui/hud/status-frame.ktx2"),
                    button("btn_close", [179, 0, 197, 19]),
                    button("character", [0, 20, 50, 39]),
                    button("character_active", [0, 20, 50, 39]),
                    button("fellowship", [52, 20, 102, 39]),
                    button("contacts", [104, 20, 156, 39]),
                ],
            ),
        ),
        (
            "status_page",
            group(
                "root",
                [0, 40, 200, 110],
                vec![
                    literal("player_name", [0, 40, 150, 60], "Template name"),
                    literal("stat_value", [0, 61, 150, 80], "Template value"),
                    literal("missing_value", [0, 80, 150, 94], "Template value"),
                    literal("fixed_label", [0, 95, 150, 110], "Static label"),
                ],
            ),
        ),
        ("second_page", group("root", [0, 40, 200, 110], vec![])),
        ("third_page", group("root", [0, 40, 200, 110], vec![])),
        (
            "exit_menu",
            group(
                "root",
                [10, 625, 200, 750],
                vec![
                    image("frame", [10, 625, 200, 750], "ui/hud/exit-frame.ktx2"),
                    literal("text_title", [20, 650, 150, 675], "Menu"),
                    button("btn_cancel", [20, 630, 80, 648]),
                ],
            ),
        ),
        (
            "inventory",
            group(
                "root",
                [0, 0, 200, 300],
                vec![node(
                    "area_char",
                    [20, 20, 175, 290],
                    NodeKind::Area {
                        area_kind: AreaKind::Number(0),
                    },
                )],
            ),
        ),
    ] {
        source.insert(format!("ui/hud/{name}.cslayout"), layout::write(&layout(root))?);
    }
    Ok(source)
}

fn literal(id: &str, rect: Rect, value: &str) -> LayoutNode {
    let mut spec = text_spec();
    spec.text = Some(TextValue::Literal(value.into()));
    node(id, rect, NodeKind::Text(spec))
}

fn chat_button(name: &str, rect: Rect, caption: Option<&str>) -> LayoutNode {
    let mut button = button(name, rect);
    let [l, t, r, b] = rect;
    let bounds = [0, 0, r - l, b - t];
    for (role, state) in [(0, "normal"), (1, "selected")] {
        let asset = format!("ui/hud/{name}-{state}.ktx2");
        let mut image = image(state, bounds, &asset);
        image.role = role;
        button.children.push(image);
    }
    if let Some(caption) = caption {
        let mut spec = text_spec();
        spec.text = caption.parse().ok().map(TextValue::Id);
        spec.font.bold = true;
        button.children.push(node("label", bounds, NodeKind::Text(spec)));
    }
    button
}
