//! The hand-over capture through the client binary (T-GST-14, T-GST-15). It runs the client once, so it
//! lives apart from `front_handover`, whose tests all run in process (docs/testing.md section 7).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

// T-GST-14 / T-GST-15: real chosen playback and placeholder zone through the capture host.
#[cfg(feature = "dev")]
#[test]
fn t_gst_14_15_synthetic_scene_and_world_capture() {
    use std::{fs, process::Command};

    let scratch = tempfile::tempdir().unwrap();
    let content = scratch.path().join("content");
    let report = scratch.path().join("report");
    cs_testdata::generate_with_looks(&content).unwrap();
    for (path, body) in [
        (
            "tables/nations.toml",
            r#"
[[row]]
id = 1
name = "front.fixture.nation"
select_scene = "profile/front/scenes/test.toml"
"#,
        ),
        (
            "tables/classes.toml",
            r#"
[[row]]
id = 1
name = "front.fixture.class"
"#,
        ),
        (
            "tables/races.toml",
            r#"
[[row]]
id = 1
name = "front.fixture.race"
nation = 1
default_class = 1
looks = 1
select_character = "characters/hero/hero.cschr"
"#,
        ),
        (
            "profile/front/scenes/test.toml",
            r#"
backdrop = 0xffa00000
fade_per_second = 1
chosen_blend = 0
clips = { waiting = "idle", in_view = "walk", chosen = "attack" }

[[slots]]
index = 0
position = [0, 0, 0]
heading = 0
create_heading = 0
spot_from = [0, 1, 0]

[[slots]]
index = 1
position = [2, 0, 0]
heading = 0
create_heading = 0
spot_from = [2, 1, 0]

[[slots]]
index = 2
position = [-2, 0, 0]
heading = 0
create_heading = 0
spot_from = [-2, 1, 0]
"#,
        ),
    ] {
        let path = content.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    let resolver = cs_pack::load_folder(
        &content,
        None,
        &cs_pack_core::Limits::default(),
        &cs_engine::assets::supported_formats(),
    )
    .unwrap();
    for table in ["nations", "classes", "races", "looks", "zones"] {
        let path = cs_profile::compiled_table_id(table);
        let bytes =
            cs_engine::assets::read_kind(&resolver, &path.parse().unwrap(), cs_pack_core::AssetKind::Table)
                .unwrap();
        fs::write(content.join(path), bytes).unwrap();
        fs::remove_file(content.join(format!("tables/{table}.toml"))).unwrap();
    }
    let package = content.join("package.toml");
    let manifest = fs::read_to_string(&package).unwrap();
    fs::write(
        package,
        format!("{manifest}\n[kinds]\ntable = ['tables/*.cstbl']\n"),
    )
    .unwrap();
    let capture = scratch.path().join("capture.toml");
    fs::write(
        &capture,
        r#"
id = "synthetic/handover"
kind = "sequence"
viewport = { width = 128, height = 96 }

[[frames]]
file = "chosen.png"
t = 0.4
align = { event = "action", dt = 0.4 }

[[frames]]
file = "load.png"
t = 1.2
align = { event = "screen:loading", dt = 0.0 }

[[frames]]
file = "world.png"
t = 2.0
align = { event = "screen:world", dt = 0.0 }

[front.stub]
account = { name = "fixture", password = "sample" }
worlds = [{ id = 1, name = "Sample world" }]

[[front.stub.characters]]
slot = 0
name = "Fixture"
nation = 1
race = 1
class = 1
level = 2
zone = 1
appearance = [0, 0]

[[front.actions]]
wait = 0.2
action = "login.submit"
args = { account = "fixture", password = "sample" }

[[front.actions]]
wait = 0.4
action = "world_list.connect"
args = { world = 0 }

[[front.actions]]
wait = 0.4
action = "select.start"
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cs-client"))
        .args(["--dev", "--capture"])
        .arg(capture)
        .arg("--content")
        .arg(content)
        .arg("--report")
        .arg(&report)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(report.join("report.json")).unwrap()).unwrap();
    let frames = data["captures"][0]["frames"].as_array().unwrap();
    let screens: Vec<_> = frames
        .iter()
        .map(|frame| frame["screen"].as_str().unwrap())
        .collect();
    assert_eq!(screens, ["character_select", "loading", "world"]);
    let read = |name| {
        cs_engine::capture::images::read_png(&report.join(name))
            .unwrap()
            .0
            .rgba
    };
    let chosen = read("chosen.png");
    assert!(
        (1..160).contains(&chosen[0]),
        "the backdrop fades during the chosen clip"
    );
    assert!(
        read("load.png")
            .as_chunks::<4>()
            .0
            .iter()
            .all(|&pixel| pixel == [0, 0, 0, 255])
    );
    assert!(
        read("world.png")
            .as_chunks::<4>()
            .0
            .iter()
            .any(|&[r, g, b, _]| [r, g, b] != [0, 0, 0])
    );
}
