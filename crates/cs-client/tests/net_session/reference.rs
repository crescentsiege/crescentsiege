//! T-REF-02 through the developer CLI, real transport, and off-screen renderer.

use std::{collections::BTreeMap, fs, path::Path, process::Output};

use cs_formats::{layout, strings};
use cs_profile::ProfileSource;
use cs_render::passes::categories::WorldCategory;
use cs_storage::{CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter};

use crate::fixture;

const ACCOUNT: &str = "ReplayFixture";
const PLAYER: &str = "ReplayWalker";
const MANIFEST: &str = r#"
id = "synthetic-walk"
kind = "session"
viewport = { width = 1024, height = 768 }

[session]
rate = 20
steps = "steps.toml"
video = "frames/frame-%05d.png"

[session.start]
account = { name = "ReplayFixture", password = "SyntheticTest9!", world = 1 }
character = { name = "ReplayWalker", race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }
time_of_day = "12:00"

[tolerance]
channel = 8
within = 0.99
mean = 2
reason = "Allow small changes from live server sampling"
"#;

const STEPS: &str = r#"
[session]
rate = 20

[[step]]
t = 0.2
action = "mark"
name = "arrival"
kind = "still"
settle = 0
[[step]]
t = 0.3
action = "click"
x = 0
y = 0
control = "task_bar.base_task01/base_right/btn_00"
hold = 0.2
[[step]]
t = 0.55
action = "mark"
name = "inventory-open"
[[step]]
t = 0.6
action = "click"
x = 0
y = 0
control = "task_bar.base_task01/base_right/btn_00"
[[step]]
t = 0.75
action = "mark"
name = "inventory-closed"
[[step]]
t = 0.9
action = "key"
name = "W"
hold = 0.35
[[step]]
t = 0.95
action = "mark"
name = "walk"
kind = "motion"
settle = 0.3
[[step]]
t = 1.45
action = "key"
name = "F"
[[step]]
t = 1.65
action = "mark"
name = "key-action"
[[step]]
t = 1.75
action = "drag"
x1 = 350
y1 = 400
x2 = 650
y2 = 400
button = "right"
duration = 1
[[step]]
t = 2.85
action = "mark"
name = "after-drag"
kind = "still"
settle = 0
"#;

const CHECKPOINTS: &str = "name,t,frame,kind,settle,draw_rate\n\
arrival,0.2,4,still,0,20\n\
inventory-open,0.55,11,still,0,20\n\
inventory-closed,0.75,15,still,0.05,20\n\
walk,0.95,19,motion,0.3,20\n\
key-action,1.65,33,still,0.05,20\n\
after-drag,2.85,57,still,0,20\n";

fn fixture_files(files: &mut BTreeMap<String, Vec<u8>>, moved: bool) {
    for (id, bytes) in cs_testdata::build_files().unwrap() {
        if ["characters/", "textures/", "meshes/", "shapes/", "environment/"]
            .iter()
            .any(|prefix| id.starts_with(prefix))
        {
            files.insert(id, bytes);
        }
    }
    let hud_settings = cs_testdata::hud::HUD
        .lines()
        .filter(|line| !line.starts_with("exp.bonus_effects") && !line.starts_with("alerts.sounds"))
        .collect::<Vec<_>>()
        .join("\n");
    let hud = cs_testdata::hud::source(&hud_settings, false).unwrap();
    for prefix in ["ui/", "strings/", "profile/", "audio/"] {
        for id in hud.list(prefix).unwrap() {
            if matches!(
                id.as_str(),
                "profile/profile.toml" | "profile/effects.toml" | "profile/front/front.toml"
            ) {
                continue;
            }
            let bytes = hud.read(&id, cs_profile::MAX_FILE_BYTES).unwrap();
            if let Some(file) = id
                .strip_prefix("strings/en/")
                .and_then(|file| file.strip_suffix(".toml"))
            {
                let table = strings::parse_source("en", file, &bytes).unwrap();
                files.insert(
                    format!("strings/en/{file}.csstr"),
                    strings::write(&table).unwrap(),
                );
            } else {
                files.insert(id, bytes);
            }
        }
    }
    let texture = files.get("textures/rgba8_nomips.ktx2").unwrap().clone();
    for name in [
        "ui/mark.ktx2",
        "ui/gauge.ktx2",
        "ui/unlisted.ktx2",
        "ui/logo-1.ktx2",
        "ui/logo-2.ktx2",
        "ui/logo-3.ktx2",
        "ui/cursor-a.ktx2",
        "ui/click-a.ktx2",
        "ui/cursor-b.ktx2",
        "ui/click-b.ktx2",
        "ui/hud/placeholder.ktx2",
        "ui/hud/map-frame.ktx2",
        "ui/hud/map-button.ktx2",
        "ui/hud/map-slider.ktx2",
        "ui/hud/notice-left.ktx2",
        "ui/hud/notice-right.ktx2",
    ] {
        files.insert(name.into(), texture.clone());
    }
    files.insert(
        "tables/looks.toml".into(),
        br#"
[[row]]
id = 1
label = "ReplayWalker"
character = "characters/hero/hero.cschr"
body = 1
"#
        .to_vec(),
    );
    let manifest = files.get_mut("profile/profile.toml").unwrap();
    *manifest = std::str::from_utf8(manifest)
        .unwrap()
        .replace("\"logout\"", "\"logout\", \"hud\"")
        .into_bytes();
    let bindings = files.get_mut("profile/controls/bindings.toml").unwrap();
    bindings.extend(b"\n[[bind]]\naction = 'move_forward'\nkeys = ['KeyW']\n");
    let registry = files.get_mut(layout::registry::ASSET_ID).unwrap();
    if moved {
        let mut value: toml::Table = toml::from_slice(registry).unwrap();
        let place = toml::from_str::<toml::Table>("place = { centre = { offset = [20, 0] } }")
            .unwrap()
            .remove("place")
            .unwrap();
        value
            .get_mut("inventory")
            .and_then(toml::Value::as_table_mut)
            .unwrap()
            .insert("place".into(), place);
        *registry = toml::to_string(&value).unwrap().into_bytes();
    }
    let file = files.get_mut("ui/hud/inventory.cslayout").unwrap();
    let mut value = layout::read(file).unwrap();
    value.root.children.push(layout::LayoutNode {
        kind: layout::NodeKind::Image {
            texture: Some("textures/rgba8_nomips.ktx2".into()),
            uv: [0.0, 0.0, 1.0, 1.0],
            animated: false,
            fps: 0.0,
        },
        id: "panel".into(),
        rect: [0, 0, 160, 140],
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: vec![],
    });
    *file = layout::write(&value).unwrap().into_bytes();
}

async fn run(input: &Path, output: &Path, record: bool, moved: bool, coords: &str) -> Output {
    let (temp, server) = fixture::server_with_files(|files| {
        fixture_files(files, moved);
        let hud = files.get_mut(cs_profile::engine::hud::FILE).unwrap();
        *hud = std::str::from_utf8(hud)
            .unwrap()
            .replace("coords.z_sign = 1", coords)
            .into_bytes();
    })
    .await;
    fixture::seed_with_gm(
        &server,
        ACCOUNT,
        PLAYER,
        [5.0, 0.0, 5.0],
        [100, 20],
        GmLevel::GameMaster,
    )
    .await;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cs-client"));
    command
        .arg("--dev")
        .arg("--run-session")
        .arg(input)
        .arg("--server")
        .arg(server.login_addr().unwrap().to_string())
        .arg("--content")
        .arg(temp.path().join("content/channels/live.release"))
        .arg("--report")
        .arg(output);
    if record {
        command.arg("--record");
    }
    tokio::task::spawn_blocking(move || command.output())
        .await
        .unwrap()
        .unwrap()
}

fn describe(output: &Output) -> String {
    format!(
        "{}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[tokio::test]
async fn gm_002_external_capture_sends_displayed_z_at_full_precision() {
    let temp = tempfile::tempdir().unwrap();
    let template = temp.path().join("template");
    fs::create_dir(&template).unwrap();
    let manifest = MANIFEST
        .replace("[session.start]", "[session.start]\nscreen = 'character_select'")
        .replace("[5, 0, 5]", "[6.125, 0, 8.123456]");
    fs::write(template.join("capture.toml"), manifest).unwrap();
    fs::write(
        template.join("steps.toml"),
        r#"
[[step]]
t = 0.1
action = "key"
name = "Enter"
[[step]]
t = 1.5
action = "mark"
name = "arrival"
"#,
    )
    .unwrap();
    fs::write(
        template.join("checkpoints.csv"),
        "name,t,frame,kind,settle,draw_rate\narrival,1.5,30,still,0,20\n",
    )
    .unwrap();

    for (case, setting, expected) in [
        ("default", "", "goto 1 6.125 8.123456"),
        ("negative", "coords.z_sign = -1", "goto 1 6.125 -8.123456"),
    ] {
        let recorded = temp.path().join(case);
        let output = run(&template, &recorded, true, false, setting).await;
        assert!(output.status.success(), "{}", describe(&output));
        let input = recorded.join("session/synthetic-walk");
        let traffic = fs::read_to_string(input.join("traffic.csv")).unwrap();
        let commands: Vec<_> = traffic
            .lines()
            .filter(|line| line.contains(",out,GmCommand,") && line.contains("goto "))
            .collect();
        assert_eq!(commands.len(), 1, "{traffic}");
        assert!(
            commands.first().unwrap().contains(&format!("\"\"{expected}\"\"")),
            "{traffic}"
        );
        assert!(
            traffic.lines().any(|line| line.contains(",in,GmResult,")
                && line.contains("ok: true")
                && line.contains("teleported to zone 1")),
            "{traffic}"
        );
    }
}

#[tokio::test]
async fn t_ref_02_records_and_replays_a_live_session_with_named_windows() {
    // T-REF-03 also exercises held clicks, timed right drags and mark metadata.
    let temp = tempfile::tempdir().unwrap();
    let template = temp.path().join("template");
    fs::create_dir(&template).unwrap();
    fs::write(template.join("capture.toml"), MANIFEST).unwrap();
    fs::write(template.join("steps.toml"), STEPS).unwrap();
    fs::write(template.join("checkpoints.csv"), CHECKPOINTS).unwrap();
    let recorded = temp.path().join("recorded");
    let output = run(&template, &recorded, true, false, "").await;
    assert!(output.status.success(), "{}", describe(&output));
    let input = recorded.join("session/synthetic-walk");
    let traffic = fs::read_to_string(input.join("traffic.csv")).unwrap();
    assert!(traffic.contains("MoveInput"), "{traffic}");
    let report = temp.path().join("report");
    let output = run(&input, &report, false, false, "").await;
    assert!(output.status.success(), "{}", describe(&output));
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(report.join("synthetic-walk/summary.json")).unwrap()).unwrap();
    let checkpoints = summary["checkpoints"].as_array().unwrap();
    assert_eq!(checkpoints.len(), 6);
    assert!(
        checkpoints
            .iter()
            .all(|checkpoint| checkpoint["status"] == "passed"),
        "{summary}"
    );
    // Q-1002: a start without `stats` masks the HP and MP gauges and numbers as `vary`.
    assert!(
        checkpoints.iter().any(|checkpoint| {
            checkpoint["frames"][0]["mask_reasons"]
                .as_array()
                .is_some_and(|reasons| {
                    reasons.iter().any(|reason| {
                        reason["reason"]
                            .as_str()
                            .is_some_and(|text| text.contains("Q-1002"))
                    })
                })
        }),
        "{summary}"
    );
    assert!(
        checkpoints[1]["frames"][0]["regions"]["inventory"].is_object(),
        "{summary}"
    );
    assert!(
        checkpoints[2]["frames"][0]["regions"]["inventory"].is_null(),
        "{summary}"
    );
    assert!(
        checkpoints[3]["frames"].as_array().unwrap().len() > 1,
        "{summary}"
    );
    let arrival = &checkpoints[0]["frames"][0];
    assert!(arrival["regions"]["sky"].is_object(), "{arrival}");
    assert!(arrival["regions"]["terrain"].is_object(), "{arrival}");

    // Edit only reference pixels the unmodified replay identified as sky.
    let categories = image::open(report.join("synthetic-walk/arrival/categories.png"))
        .unwrap()
        .into_rgba8();
    let frame = input.join(arrival["file"].as_str().unwrap());
    let mut stock = image::open(&frame).unwrap().into_rgba8();
    assert_eq!(stock.dimensions(), categories.dimensions());
    let mut changed_pixels = 0;
    for (pixel, category) in stock.pixels_mut().zip(categories.pixels()) {
        if category.0 == WorldCategory::Sky.colour() {
            for channel in &mut pixel.0[..3] {
                *channel ^= 0x80;
            }
            changed_pixels += 1;
        }
    }
    assert!(changed_pixels > 0);
    stock.save(&frame).unwrap();

    let changed = temp.path().join("changed");
    let output = run(&input, &changed, false, true, "").await;
    assert!(!output.status.success(), "{}", describe(&output));
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(changed.join("synthetic-walk/summary.json")).unwrap()).unwrap();
    let sky = &summary["checkpoints"][0]["frames"][0]["regions"]["sky"];
    assert_eq!(sky["passed"], false, "{sky}");
    assert!(sky["score"].as_f64().unwrap() > 0.9, "{sky}");
    assert_eq!(
        summary["checkpoints"][0]["frames"][0]["regions"]["terrain"]["passed"],
        true
    );
    assert!(
        summary["largest_differences"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                row["checkpoint"] == "arrival" && row["region"] == "sky" && row["passed"] == false
            }),
        "{summary}"
    );
    assert!(
        summary["largest_differences"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                row["checkpoint"] == "inventory-open"
                    && row["region"] == "inventory"
                    && row["passed"] == false
            }),
        "{summary}"
    );
}

const SEEDED_START: &str = r#"
account = { name = "ReplayFixture", password = "SyntheticTest9!", world = 1 }
time_of_day = "12:00"
weather = [{ t = 0, type = 1, amount = 10 }, { t = 0.3, type = 1, amount = 25 }]
camera = { yaw = 0, pitch = 25, distance = 6 }
hotkey_page = 2
hotkeys = [{ page = 2, slot = 1, skill = 300 }]

[character]
name = "ReplayWalker"
race = 1
class = 1
level = 2
zone = 2
position = [8.25, 0, 7.5]
heading = 235
money = 42
bag = [[5, 1001, 1]]
equipment = [["right_hand", 1001]]
skill_points = { tactics = 1 }
skills = [300, 301]
"#;

const SEEDED_STEPS: &str = r#"
[[step]]
t = 0.2
action = "key"
name = "1"

[[step]]
t = 0.35
action = "click"
x = 0
y = 0
control = "task_bar.base_task01/base_right/btn_00"

[[step]]
t = 0.5
action = "mark"
name = "image"
"#;

fn seeded_files(files: &mut BTreeMap<String, Vec<u8>>) {
    fixture_files(files, false);
    let raw = files.get_mut(layout::registry::ASSET_ID).unwrap();
    let mut registry = toml::from_slice::<toml::Table>(raw).unwrap();
    registry.insert(
        "hotkeys".into(),
        toml::Value::Table(toml::Table::from_iter([
            ("layout".into(), "ui/hud/inventory.cslayout".into()),
            ("place".into(), "centre".into()),
        ])),
    );
    *raw = toml::to_string(&registry).unwrap().into_bytes();
    files.insert(
        "tables/skill_pages.toml".into(),
        br#"
[[row]]
id = 1
key = "tactics"
"#
        .to_vec(),
    );
    files.insert(
        "tables/skills.toml".into(),
        br#"
[[row]]
id = 300
name = "skill.synthetic"
page = 1
required = 1
aim = "self"
affects = "self"

[[row]]
id = 301
name = "skill.synthetic_locked"
page = 1
required = 2
"#
        .to_vec(),
    );
    files.get_mut("profile/controls/bindings.toml").unwrap().extend(
        b"
[[bind]]
action = 'hotkey:1'
keys = ['Digit1']
",
    );
}

const SEEDED_ICON: [u8; 4] = [255, 0, 255, 255];

fn seeded_inventory_files(files: &mut BTreeMap<String, Vec<u8>>) {
    use cs_formats::texture::{
        self, ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    };

    let file = files.get_mut(layout::registry::ASSET_ID).unwrap();
    let mut registry: toml::Table = toml::from_slice(file).unwrap();
    let place = toml::from_str::<toml::Table>("place = { centre = { offset = [200, 0] } }")
        .unwrap()
        .remove("place")
        .unwrap();
    registry
        .get_mut("inventory")
        .and_then(toml::Value::as_table_mut)
        .unwrap()
        .insert("place".into(), place);
    *file = toml::to_string(&registry).unwrap().into_bytes();
    let file = files.get_mut("ui/hud/inventory.cslayout").unwrap();
    let mut inventory = layout::read(file).unwrap();
    let panel = inventory.root.children.first().unwrap().clone();
    for (id, kind, rect) in [("gear4", 1, [10, 10, 30, 30]), ("bag5", 2, [40, 10, 60, 30])] {
        let mut cell = panel.clone();
        cell.id = id.into();
        cell.rect = rect;
        cell.kind = layout::NodeKind::Area {
            area_kind: layout::AreaKind::Number(kind),
        };
        inventory.root.children.push(cell);
    }
    *file = layout::write(&inventory).unwrap().into_bytes();
    files.insert(
        "tables/inventory_areas.toml".into(),
        br#"
[[row]]
id = 4
key = "worn"
kind = "worn"

[[row]]
id = 7
key = "bag"
kind = "bag"
size = 8
"#
        .to_vec(),
    );
    files.insert(
        "profile/ui/items.toml".into(),
        br#"
[iwn]
area_kinds = [
    { window = "inventory", kind = 1, role = "inv", area = 4, slots = { "4" = 0 } },
    { window = "inventory", kind = 2, role = "inv", area = 7 },
]
"#
        .to_vec(),
    );
    let item_strings = strings::parse_source(
        "en",
        "items",
        br#"
"items.cannot_equip" = "Cannot equip this item."
"items.destroy_confirm" = "Destroy this item?"
"items.count.quantity" = "Quantity"
"#,
    )
    .unwrap();
    files.insert(
        "strings/en/items.csstr".into(),
        strings::write(&item_strings).unwrap(),
    );
    let items = files.get_mut("tables/items.toml").unwrap();
    *items = std::str::from_utf8(items)
        .unwrap()
        .replace("id = 1001", "id = 1001\nicon = 'textures/seeded_icon.ktx2'")
        .into_bytes();
    let icon = texture::write(&WriteTexture {
        info: TextureInfo {
            width: 1,
            height: 1,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Default::default(),
        },
        supercompression: Supercompression::None,
        levels: &[&SEEDED_ICON],
        global_data: &[],
    })
    .unwrap();
    files.insert("textures/seeded_icon.ktx2".into(), icon);
}

async fn capture_cli(mode: &str, input: &Path, release: &Path, report: &Path, extra: &[&str]) -> Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_cs-client"));
    command
        .arg("--dev")
        .arg(mode)
        .arg(input)
        .arg("--content")
        .arg(release)
        .arg("--report")
        .arg(report)
        .args(extra);
    tokio::task::spawn_blocking(move || command.output())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn ref_030_embedded_arrival_opens_notice_only_with_authored_lines() {
    let fixture = tempfile::tempdir().unwrap();
    let content = fixture.path().join("content");
    fixture::release_with_roles(&content, |files| fixture_files(files, false), &BTreeMap::new());
    let root = fixture.path().join("reference");
    let sessions = [
        ("with-notices", "notices = ['Welcome', '#Event', 'Today']", true),
        ("without-notices", "", false),
    ];
    for (id, notices, _) in sessions {
        let folder = root.join("session").join(id);
        fs::create_dir_all(folder.join("frames")).unwrap();
        fs::write(
            folder.join("capture.toml"),
            format!(
                r#"
id = "{id}"
kind = "session"
[session]
rate = 20
steps = "steps.toml"
video = "frames/frame-%05d.png"
[session.start]
character = {{ race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }}
{notices}
[tolerance]
channel = 255
within = 1
mean = 255
reason = "Check which windows open on arrival"
"#
            ),
        )
        .unwrap();
        fs::write(
            folder.join("steps.toml"),
            "[[step]]\nt = 0\naction = 'mark'\nname = 'arrival'\n",
        )
        .unwrap();
        fs::write(
            folder.join("checkpoints.csv"),
            "name,t,frame,kind,settle,draw_rate\narrival,0,0,still,0,20\n",
        )
        .unwrap();
        fs::write(folder.join("frames.csv"), "file,t\nframes/frame-00000.png,0\n").unwrap();
        fs::write(folder.join("traffic.csv"), "t,direction,message,fields,bundled\n").unwrap();
        image::RgbaImage::from_pixel(1024, 768, image::Rgba([0, 0, 0, 255]))
            .save(folder.join("frames/frame-00000.png"))
            .unwrap();
    }

    let report = fixture.path().join("report");
    let release = content.join("channels/live.release");
    let output = capture_cli("--run-captures", &root, &release, &report, &[]).await;
    assert!(output.status.success(), "{}", describe(&output));
    for (id, _, expected) in sessions {
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(report.join(id).join("summary.json")).unwrap()).unwrap();
        let windows = summary["checkpoints"][0]["frames"][0]["windows"]
            .as_array()
            .unwrap();
        assert_eq!(
            windows.iter().any(|window| window["name"] == "notice"),
            expected,
            "{summary}"
        );
    }
}

#[tokio::test]
async fn t_ref_02_replays_recorded_manifest_shape_with_timed_masks() {
    // T-REF-03 reads the recorded frame layout and unions masks from both TOML files.
    let fixture = tempfile::tempdir().unwrap();
    let content = fixture.path().join("content");
    fixture::release_with_roles(
        &content,
        |files| {
            seeded_files(files);
            let text = strings::parse_source(
                "en",
                "replay",
                br#"
replay.nation = "nation_a"
replay.training = "Training"
"#,
            )
            .unwrap();
            files.insert("strings/en/replay.csstr".into(), strings::write(&text).unwrap());
            files.insert(
                "tables/skill_trees.toml".into(),
                br#"
[[row]]
id = 1
label = "replay.training"
page = 1
"#
                .to_vec(),
            );
            files.insert(
                "tables/nations.toml".into(),
                br#"[[row]]
id = 1
name = "replay.nation"
select_scene = "profile/front/scenes/replay.toml"
"#
                .to_vec(),
            );
            files.insert(
                "profile/front/scenes/replay.toml".into(),
                (0..3).map(|index| format!("[[slots]]\nindex = {index}\nposition = [0, 0, 0]\nheading = 0\ncreate_heading = 0\nspot_from = [0, 1, 0]\n")).collect::<String>().into_bytes(),
            );
        },
        &BTreeMap::new(),
    );
    let reference = fixture.path().join("reference");
    let session = reference.join("session/example");
    for subdir in ["csv", "frames"] {
        fs::create_dir_all(session.join(subdir)).unwrap();
    }
    // Keep the recorded field shapes and replace placeholders with valid synthetic content and timings.
    let manifest = include_str!("../fixtures/session-manifest-shape.toml")
        .lines()
        .map(|line| {
            if line.starts_with("skills =") {
                "skills = [300, 301]"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        .replace("rate = 1\n", "rate = 20\n")
        .replace("zone_row = 1", "zone_row = 99")
        .replace("t = 1.5", "t = 0.0")
        .replace(
            "{ page = 1, slot = 1, skill = 1 }, { page = 1, slot = 1, skill = 1 }",
            "{ page = 1, slot = 1, skill = 300 }, { page = 1, slot = 2, skill = 301 }",
        )
        .replace("[[0, 1, 9999], [1, 1, 5]]", "[[0, 1001, 1], [1, 2001, 1]]")
        .replace("[0.0, 0.0, 0.0]", "[5.0, 0.0, 5.0]")
        .replace(
            "[[\"upper\", 1], [\"hands\", 1]]",
            "[[\"right_hand\", 1001], [\"back\", 2001]]",
        )
        .replace("tree_a = 1", "Training = 1")
        .replace(
            "[settings]\n",
            "[settings]\n\"input.bindings\" = { move_forward = [\"KeyW\"] }\n",
        )
        .replace("resolution = [1, 1]", "resolution = [1024, 768]")
        .replace("view_distance = 1", "view_distance = 256")
        .replace("effect_distance = 1", "effect_distance = 32")
        .replace("window_mode = \"text\"", "window_mode = \"windowed\"")
        .replace("cursor = \"text\"", "cursor = \"system\"")
        .replace("\"checkpoints.csv\"", "\"csv/marks.csv\"")
        .replace("\"traffic.csv\"", "\"csv/messages.csv\"")
        .replace("\"frames.csv\"", "\"csv/times.csv\"")
        .replace("[15.0, 104.0]", "[0.1, 0.2]");
    let (start, end) = manifest.rsplit_once("\nname = \"text\"").unwrap();
    let manifest = format!(
        "{start}\nname = \"outside\"{end}\n[tolerance]\nchannel = 255\nwithin = 1.0\nmean = 255\nreason = 'Measure unmasked pixels against a synthetic image'\n"
    ).replacen("\nname = \"text\"", "\nname = \"inside\"", 1);
    fs::write(session.join("capture.toml"), manifest).unwrap();
    fs::write(
        session.join("steps.toml"),
        r#"
[[mask]]
rect = [3, 3, 1, 1]
reason = "steps-only pixel"
t = [0.1, 0.2]

[[step]]
t = 0.2
action = "mark"
name = "inside"
[[step]]
t = 0.4
action = "mark"
name = "outside"
"#,
    )
    .unwrap();
    fs::write(
        session.join("csv/marks.csv"),
        concat!(
            "name,t,frame,kind,settle,draw_rate\n",
            "inside,0.2,4,still,0,20\n",
            "outside,0.4,8,still,0,20\n",
        ),
    )
    .unwrap();
    fs::write(
        session.join("csv/messages.csv"),
        "t,direction,message,fields,bundled\n",
    )
    .unwrap();
    fs::write(
        session.join("csv/times.csv"),
        "frame,t,grab,recorded_frame\n4,0.2,0.21,5\n8,0.4,0.41,9\n",
    )
    .unwrap();
    for index in [4, 8] {
        image::RgbaImage::from_pixel(1024, 768, image::Rgba([0, 0, 0, 255]))
            .save(session.join(format!("frames/frame-{index:05}.png")))
            .unwrap();
    }

    let report = fixture.path().join("report");
    let release = content.join("channels/live.release");
    let output = capture_cli("--run-captures", &reference, &release, &report, &[]).await;
    assert!(output.status.success(), "{}", describe(&output));
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(report.join("example/summary.json")).unwrap()).unwrap();
    let checkpoints = &summary["checkpoints"];
    let inside = &checkpoints[0]["frames"][0];
    let outside = &checkpoints[1]["frames"][0];
    assert_eq!(checkpoints[0]["status"], "passed", "{summary}");
    assert_eq!(checkpoints[1]["status"], "passed", "{summary}");
    let masks = inside["mask_reasons"].as_array().unwrap();
    assert!(masks.contains(&serde_json::json!({"rect": [1, 1, 1, 1], "reason": "text"})));
    assert!(masks.contains(&serde_json::json!({"rect": [3, 3, 1, 1], "reason": "steps-only pixel"})));
    let difference = image::open(report.join("example/inside/difference.png"))
        .unwrap()
        .into_rgba8();
    assert_eq!(difference.get_pixel(3, 3).0, [128, 128, 128, 255]);
    assert_eq!(
        outside["total"]["pixels"].as_u64().unwrap() - inside["total"]["pixels"].as_u64().unwrap(),
        250 * 125 + 1
    );
    let notes = summary["setup_notes"].as_array().unwrap();
    for field in ["tree_b", "custom.sound_duplicate"] {
        assert!(
            notes.iter().any(|note| note.as_str().unwrap().contains(field)),
            "{summary}"
        );
    }
    for field in [
        "Training",
        "skill 300",
        "wanted money",
        "wanted bag slot",
        "input.bindings",
        "audio.music",
        "video.shadows",
    ] {
        assert!(
            !notes.iter().any(|note| note.as_str().unwrap().contains(field)),
            "{summary}"
        );
    }
}

#[tokio::test]
async fn t_ref_02_replays_storage_seed_and_ref_020a_single_capture() {
    let fixture = tempfile::tempdir().unwrap();
    let template = fixture.path().join("template");
    fs::create_dir(&template).unwrap();
    let manifest = format!(
        r#"
id = "seeded-walk"
kind = "session"
viewport = {{ width = 1024, height = 768 }}
[session]
rate = 60
steps = "steps.toml"
video = "frames/frame-%05d.png"
[session.start]
{start}
"#,
        start = SEEDED_START.replace("[character]", "[session.start.character]")
    );
    fs::write(template.join("capture.toml"), manifest).unwrap();
    fs::write(template.join("steps.toml"), SEEDED_STEPS).unwrap();
    fs::write(
        template.join("checkpoints.csv"),
        "name,t,frame,kind,settle,draw_rate
image,0.5,30,still,0,60
",
    )
    .unwrap();

    let (content, server) = fixture::server_with_files(|files| {
        seeded_files(files);
        seeded_inventory_files(files);
    })
    .await;
    let storage = server.storage();
    let serials = storage.reserve_item_serials(1).unwrap().await.unwrap();
    let inventory = [(4, 0), (7, 5)]
        .into_iter()
        .zip(serials)
        .map(|((area, index), serial)| InventorySlot {
            place: ItemPlace { area, index },
            item: ItemInstance {
                serial: (1 << 48) | serial,
                item: 1001,
                count: 1,
                durability: 0,
                state: 0,
                expires: None,
                props: vec![],
            },
        })
        .collect::<Vec<_>>();
    assert_eq!(inventory.len(), 2);
    fixture::seed_character(
        &server,
        ACCOUNT,
        GmLevel::GameMaster,
        NewCharacter {
            account_id: cs_storage::AccountId(0),
            world: 1,
            slot: 0,
            name: PLAYER.into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            state: CharacterState {
                zone: 2,
                position: [8.25, 0.0, 7.5],
                heading: 125_f32.to_radians(),
                level: 2,
                hp: u32::MAX,
                mp: u32::MAX,
                money: 42,
                skill_points: BTreeMap::from([(1, 1)]),
                inventory: inventory.into(),
                ..Default::default()
            },
        },
    )
    .await;

    let release = content.path().join("content/channels/live.release");
    let reference = fixture.path().join("reference");
    let output = capture_cli(
        "--run-session",
        &template,
        &release,
        &reference,
        &["--server", &server.login_addr().unwrap().to_string(), "--record"],
    )
    .await;
    assert!(output.status.success(), "{}", describe(&output));
    let session = reference.join("session/seeded-walk");
    let traffic = fs::read_to_string(session.join("traffic.csv")).unwrap();
    assert!(
        traffic
            .lines()
            .any(|line| line.contains(",out,SkillCast,") && line.contains("300")),
        "{traffic}\n{}",
        fs::read_to_string(session.join("recording.json")).unwrap()
    );
    assert!(
        traffic
            .lines()
            .any(|line| line.starts_with("0.300000000,out,GmCommand,") && line.contains("weather 1 25")),
        "{traffic}"
    );

    let single = reference.join("hud/synthetic-still");
    let no_setup = reference.join("windows/missing-setup");
    let screenshot = "kind = 'screenshot'
viewport = { width = 1024, height = 768 }";
    for folder in [&single, &no_setup] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("capture.toml"), screenshot).unwrap();
    }
    fs::write(
        single.join("start.toml"),
        format!(
            "compare = 'ui'
{SEEDED_START}"
        ),
    )
    .unwrap();
    fs::write(single.join("steps.toml"), SEEDED_STEPS).unwrap();
    let frames = fs::read_to_string(session.join("frames.csv")).unwrap();
    let (still, _) = frames.lines().last().unwrap().split_once(',').unwrap();
    fs::copy(session.join(still), single.join("image.png")).unwrap();

    let report = fixture.path().join("report");
    let output = capture_cli("--run-captures", &reference, &release, &report, &[]).await;
    assert!(output.status.success(), "{}", describe(&output));
    let load = |name: &str| -> serde_json::Value {
        serde_json::from_slice(&fs::read(report.join(name)).unwrap()).unwrap()
    };
    let suite = load("report.json");
    assert_eq!(
        (suite["passed"].as_u64(), suite["skipped"].as_u64()),
        (Some(2), Some(1)),
        "{suite}"
    );
    assert_eq!(suite["captures"][2]["reason"], "no setup");
    for id in ["seeded-walk", "synthetic-still"] {
        let summary = load(&format!("{id}/summary.json"));
        assert_eq!(summary["checkpoints"][0]["status"], "passed", "{summary}");
        assert_eq!(summary["checkpoints"][0]["name"], "image");
        let notes = summary["setup_notes"].as_array().unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.as_str().unwrap().contains("skill 301 is not learned")),
            "{summary}"
        );
        for field in [
            "skill 300",
            "wanted zone",
            "wanted heading",
            "wanted money",
            "wanted bag slot",
        ] {
            assert!(
                !notes.iter().any(|note| note.as_str().unwrap().contains(field)),
                "{summary}"
            );
        }
        let actual = image::open(report.join(id).join("image/actual.png"))
            .unwrap()
            .into_rgba8();
        let windows = summary["checkpoints"][0]["frames"][0]["windows"]
            .as_array()
            .unwrap();
        let inventory = windows
            .iter()
            .find(|window| window["name"] == "inventory")
            .unwrap();
        let [left, top, _, _]: [u32; 4] = serde_json::from_value(inventory["rect"].clone()).unwrap();
        let icons = [20, 50].map(|x| actual.get_pixel(left + x, top + 20).0);
        assert_eq!(icons, [SEEDED_ICON; 2], "{id}: worn and bag cells");
    }
    let ui = load("synthetic-still/summary.json");
    assert!(
        ui["checkpoints"][0]["frames"][0]["regions"]["world"].is_null(),
        "{ui}"
    );
}

#[tokio::test]
async fn t_ref_02_replays_timed_setup_and_each_listed_still() {
    let fixture = tempfile::tempdir().unwrap();
    let content = fixture.path().join("content");
    fixture::release_with_roles(
        &content,
        |files| {
            fixture_files(files, false);
            files.insert(
                "tables/npc_templates.toml".into(),
                fixture::M6_NPC_TEMPLATES.as_bytes().to_vec(),
            );
            files.insert("tables/npc_combat.toml".into(), b"[[row]]\nid = 1\nhp_max = 300\naggression = 'passive'\n[[row]]\nid = 2\nhp_max = 300\naggression = 'passive'\n".to_vec());
        },
        &BTreeMap::new(),
    );
    let root = fixture.path().join("reference");
    let folder = root.join("hud/timed-setup");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("capture.toml"),
        r#"
id = "timed-setup"
kind = "sequence"
viewport = { width = 1024, height = 768 }
[tolerance]
channel = 255
within = 1
mean = 255
reason = "Verify that the synthetic setup reaches the marked stills"
[[frames]]
file = "notice.png"
t = 0.0
[[frames]]
file = "arrival.png"
t = 0.5
[[frames]]
file = "death.png"
t = 1.0
"#,
    )
    .unwrap();
    fs::write(folder.join("start.toml"), r#"
compare = "ui"
letters = [{ from = "Synthetic Sender", title = "Parcel", text = "Ready", coins = 10, read = true }]
character = { name = "ReplayWalker", race = 1, class = 1, level = 1, zone = 1, position = [12, 0, 12], heading = 0 }
party = { size = 2 }
clan = { grade = 3, role = "member" }
[[placements]]
id = "guard"
kind = "monster"
template = 1
ahead = 2
hold = true
[[placements]]
id = "companion"
kind = "player"
name = "Replay Friend"
ground = [13, 12]
party = true
friend = true
[[server_events]]
t = 0.05
event = "remote_turn"
entity = "guard"
heading = 90
[[server_events]]
t = 0.10
event = "release_npc"
entity = "guard"
[[server_events]]
t = 0.15
event = "notice_top"
text = "Synthetic replay notice"
[[server_events]]
t = 0.20
event = "experience"
amount = 10
[[server_events]]
t = 0.35
event = "remote_move"
entity = "companion"
x = 13.3
z = 12
speed = 1
kind = "move"
[[server_events]]
t = 0.70
event = "zone_change"
zone = 2
position = [15, 0, 15]
heading = 180
[[server_events]]
t = 1.4
event = "die"
"#).unwrap();
    fs::write(
        folder.join("steps.toml"),
        r#"
[[step]]
t = 0.60
action = "mark"
name = "notice"
[[step]]
t = 1.25
action = "mark"
name = "arrival"
[[step]]
t = 1.75
action = "mark"
name = "death"
"#,
    )
    .unwrap();
    for file in ["notice.png", "arrival.png", "death.png"] {
        image::RgbaImage::from_pixel(1024, 768, image::Rgba([0, 0, 0, 255]))
            .save(folder.join(file))
            .unwrap();
    }
    let report = fixture.path().join("report");
    let output = capture_cli(
        "--run-captures",
        &root,
        &content.join("channels/live.release"),
        &report,
        &[],
    )
    .await;
    assert!(output.status.success(), "{}", describe(&output));
    let summary: serde_json::Value =
        serde_json::from_slice(&fs::read(report.join("timed-setup/summary.json")).unwrap()).unwrap();
    assert_eq!(summary["setup_notes"], serde_json::json!([]), "{summary}");
    for (checkpoint, name) in summary["checkpoints"]
        .as_array()
        .unwrap()
        .iter()
        .zip(["notice", "arrival", "death"])
    {
        assert_eq!(checkpoint["name"], name);
        assert_eq!(checkpoint["kind"], "still");
        assert_eq!(checkpoint["status"], "passed", "{checkpoint}");
        assert_eq!(checkpoint["frames"][0]["file"], format!("{name}.png"));
        assert!(
            checkpoint["frames"][0]["regions"]["world"].is_null(),
            "{checkpoint}"
        );
    }
    assert_eq!(summary["checkpoints"].as_array().unwrap().len(), 3);
}
