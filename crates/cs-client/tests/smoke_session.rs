//! T-TST-03 on generated releases, including monster preparation, skill preparation and playability failures.

#![cfg(all(feature = "dev", feature = "dev-plaintext"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::{
    fs,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use cs_client::capture::{
    run_smoke, run_smoke_create, run_smoke_front_end, run_smoke_without_item_spawns, run_smoke_world_entry,
};
use cs_formats::layout::registry;
use cs_pack_core::{ClientVersions, Limits, ReleaseIdentity, ReleaseManifest, ReleasePackage};
use cs_render::GpuDevice;
use cs_testdata::smoke;
use serde_json::{Value, json};
use tempfile::TempDir;

#[test]
fn t_tst_03_smoke_session() {
    with_gpu(run_cases);
}

/// TST-042A on the synthetic release: the first window opens at the profile's display defaults, and a typed login
/// on the login screen shows the embedded server's world in the first row, hides the unused rows, and the first row
/// and `connect` reach the character screens. Without `profile/ui/settings.toml` the first window fails, naming it.
#[test]
fn tst_042a_front_end_pass_logs_in_through_the_login_screen() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_front_end(&release, &temp.path().join("report"), gpu).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        assert!(report.session_error.is_none());
        let [window, login] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!((window.step, window.name), (7, "first window"));
        assert!(window.passed, "{:#}", window.measured);
        assert_eq!(
            window.measured["opened"],
            json!({"mode": "windowed", "size": [1280, 720]})
        );
        assert_eq!((login.step, login.name), (8, "login to world"));
        assert!(login.passed, "{:#}", login.measured);
        assert_eq!(login.measured["typed_account"], "Smoke0");
        assert_eq!(login.measured["flat"], false);
        let rows = login.measured["rows"].as_array().unwrap();
        let group = login.measured["groups_sent"][0]["group"].as_str().unwrap();
        assert!(!group.is_empty());
        assert_eq!(rows[0]["text"], group);
        assert!(rows.len() > 1 && rows[1..].iter().all(|row| row["text"] == ""));
        assert_eq!(login.measured["entries"].as_array().unwrap().len(), 1);
        assert!(login.measured["reached"].is_string());

        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        fs::remove_file(input.join("profile/ui/settings.toml")).unwrap();
        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_front_end(&release, &temp.path().join("report"), gpu).unwrap();
        let window = &report.steps[0];
        assert!(!window.passed);
        assert_eq!(window.measured["file"], "profile/ui/settings.toml");
    });
}

/// Turns the synthetic release's login world list into GST-052A's list form, as an older login authors it: one list
/// control inside a group window beside the group's own connect button, with the group roles turned off.
fn use_list_world_list(input: &Path) {
    use cs_formats::layout::{self, LayoutNode, NodeKind};

    let path = input.join("ui/login.cslayout");
    let mut login = layout::read(&fs::read(&path).unwrap()).unwrap();
    let at = login
        .root
        .children
        .iter()
        .position(|node| node.id == "world_list")
        .unwrap();
    let old = login.root.children.remove(at);
    let find = |id: &str| old.children.iter().find(|node| node.id == id).unwrap().clone();
    let (name, mut connect) = (find("group_1"), find("connect"));
    let NodeKind::Text(text) = &name.kind else {
        panic!("expected a text control");
    };
    let mut list = name.clone();
    list.id = "server_list".into();
    list.rect = [20, 20, 150, 200];
    list.kind = NodeKind::List {
        font: text.font.clone(),
        row_colour: 0xffff_ffff,
    };
    connect.id = "pick".into();
    connect.rect = [20, 205, 100, 229];
    login.root.children.insert(
        at,
        LayoutNode {
            id: "servers".into(),
            rect: [40, 20, 200, 270],
            children: vec![list, connect],
            ..old.clone()
        },
    );
    fs::write(&path, layout::write(&login).unwrap()).unwrap();
    let screens = input.join(cs_profile::engine::front::SCREENS_FILE);
    let mut text = fs::read_to_string(&screens).unwrap();
    text.push_str(
        "\n[login]\nworld_list='servers/server_list'\nconnect='servers/pick'\n'group_name.{n}'=''\n\
         'group_mark_left.{n}'=''\n'group_mark_right.{n}'=''\n",
    );
    fs::write(screens, text).unwrap();
}

/// TST-042A, GST-052A: with a list-form world list the login step checks that the list's rows hold the worlds'
/// names, selects the first row with a click, and connects to reach the character screens.
#[test]
fn tst_042a_gst_052a_login_selects_the_first_row_of_a_list_world_list() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_list_world_list(&input);
        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_front_end(&release, &temp.path().join("report"), gpu).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        assert!(report.session_error.is_none());
        let login = report.steps.iter().find(|step| step.step == 8).unwrap();
        assert!(login.passed, "{:#}", login.measured);
        assert_eq!(login.measured["form"], "list");
        let sent = login.measured["worlds_sent"].as_array().unwrap();
        assert!(!sent.is_empty());
        assert_eq!(login.measured["list_rows"].as_array().unwrap(), sent);
        assert!(sent.iter().all(|name| !name.as_str().unwrap().trim().is_empty()));
        assert_eq!(login.measured["selected_row"], 0);
        assert!(login.measured["reached"].is_string());
    });
}

/// GST-104A as an older select window has it: `front.select.select_or_create`, and a select bar without `start` or
/// `create` controls (`create` turned off, `start` left at its default path, which resolves to nothing).
fn use_select_or_create(input: &Path) {
    use cs_formats::layout;

    let path = input.join("ui/smoke/character_select.cslayout");
    let mut select = layout::read(&fs::read(&path).unwrap()).unwrap();
    select
        .root
        .children
        .retain(|node| !matches!(node.id.as_str(), "start" | "create"));
    fs::write(&path, layout::write(&select).unwrap()).unwrap();
    let screens = input.join(cs_profile::engine::front::SCREENS_FILE);
    let text = fs::read_to_string(&screens).unwrap();
    fs::write(
        &screens,
        text.replacen("[character_select]\n", "[character_select]\ncreate=''\n", 1),
    )
    .unwrap();
    let front = input.join(cs_profile::engine::front::FRONT_FILE);
    let text = fs::read_to_string(&front).unwrap();
    fs::write(&front, format!("{text}\n[select]\nselect_or_create=true\n")).unwrap();
}

/// TST-042, GST-101, GST-104A: without a `start` control the session enters the world with Enter on the selected
/// character, so the world steps run.
#[test]
fn tst_042_gst_104a_world_entry_starts_with_enter_without_a_start_control() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_select_or_create(&input);
        let report = run_case(gpu, &input, &temp);
        assert!(report.session_error.is_none(), "{report:#?}");
        let create = &report.steps[0];
        assert!(create.passed, "{:#}", create.measured);
        assert!(
            create
                .measured
                .as_array()
                .unwrap()
                .iter()
                .all(|race| race["result"]["opened_by"] == "enter"),
            "{:#}",
            create.measured
        );
        let walk = &report.steps[1];
        assert_eq!(walk.name, "walk and run");
        assert!(walk.passed, "{:#}", walk.measured);
        // The world entry per nation started the one nation by Enter. Without an exit menu there is no way back to
        // character select, so its character stayed in the world for the steps that follow.
        let (passed, entry) = world_entry(&report);
        assert!(passed, "{entry:#}");
        let [nation] = entry["nations"].as_array().unwrap().as_slice() else {
            panic!("{entry:#}");
        };
        assert_eq!(starts(nation), [("enter", true)], "{nation:#}");
        assert!(
            nation["left_in_world"]
                .as_str()
                .is_some_and(|reason| reason.contains("no exit_menu")),
            "{nation:#}"
        );
        assert!(
            nation["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|skip| skip["start"] == "start_region"
                    && skip["reason"].as_str().unwrap().contains("no start_region")),
            "{nation:#}"
        );
        eprintln!("world entry per nation took {} s", entry["seconds"]);
    });
}

/// TST-042's world entry per nation in a report: whether it passed, and what it measured.
fn world_entry(report: &cs_client::capture::SmokeReport) -> (bool, &Value) {
    let entry = report.steps.iter().find(|step| step.step == 14).unwrap();
    assert_eq!(entry.name, "world entry per nation");
    (entry.passed, &entry.measured)
}

/// Each start a nation ran, with whether it entered the world.
fn starts(nation: &Value) -> Vec<(&str, bool)> {
    nation["starts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|start| {
            (
                start["start"].as_str().unwrap(),
                start["passed"].as_bool().unwrap(),
            )
        })
        .collect()
}

/// Registers a window `name`, placed by `place`, holding a button for each of `buttons` and a text control for each of `texts`,
/// made from the synthetic create window's button and the login screen's text control.
fn add_window(input: &Path, name: &str, place: &str, buttons: &[&str], texts: &[&str]) {
    use cs_formats::layout::{self, LayoutNode};

    let read = |path: &str| layout::read(&fs::read(input.join(path)).unwrap()).unwrap();
    let mut window = read("ui/smoke/character_create.cslayout");
    let button = window
        .root
        .children
        .iter()
        .find(|node| node.id == "create")
        .unwrap()
        .clone();
    let login = read("ui/login.cslayout");
    let text = login
        .root
        .children
        .iter()
        .find(|node| node.id == "world_list")
        .and_then(|list| list.children.iter().find(|node| node.id == "group_1"))
        .unwrap()
        .clone();
    let cell = |index: usize, top: i32| {
        let left = 4 + 95 * i32::try_from(index).unwrap();
        [left, top, left + 89, top + 37]
    };
    let buttons = buttons.iter().enumerate().map(|(index, id)| LayoutNode {
        id: (*id).into(),
        rect: cell(index, 5),
        ..button.clone()
    });
    let texts = texts.iter().enumerate().map(|(index, id)| LayoutNode {
        id: (*id).into(),
        rect: cell(index, 47),
        ..text.clone()
    });
    window.root.children = buttons.chain(texts).collect();
    window.root.rect = [0, 0, 300, 90];
    let asset = format!("ui/smoke/{name}.cslayout");
    fs::write(input.join(&asset), layout::write(&window).unwrap()).unwrap();
    let path = input.join(registry::ASSET_ID);
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        format!("{text}\n[{name}]\nlayout = {asset:?}\nplace = {place}\n"),
    )
    .unwrap();
}

/// GST-165: an exit menu whose `btn_chr` returns to character select, right of the synthetic HUD's chat and info
/// boxes, which lie over the viewport's centre.
fn use_exit_menu(input: &Path) {
    add_window(
        input,
        "exit_menu",
        "{centre={offset=[300,0]}}",
        &["btn_chr", "btn_exit", "btn_cancel"],
        &[],
    );
}

/// GST-102: a `start_region` on the synthetic select scene, around the lower middle of the viewport.
fn use_start_region(input: &Path) {
    let scene = input.join("profile/front/scenes/smoke.toml");
    let text = fs::read_to_string(&scene).unwrap();
    fs::write(&scene, format!("start_region=[0.36,0.44,0.64,0.86]\n{text}")).unwrap();
}

/// A second nation for the synthetic release's second race, without a select scene (GST-080, Q-2111), chosen on the
/// release's nation select with a confirmation window (GST-070, GST-072).
fn use_second_nation_without_a_scene(input: &Path) {
    let nations = input.join("tables/nations.toml");
    let text = fs::read_to_string(&nations).unwrap();
    fs::write(
        &nations,
        format!("{text}\n[[row]]\nid=2\nname='playtest.nation'\n"),
    )
    .unwrap();
    let races = input.join("tables/races.toml");
    let text = fs::read_to_string(&races).unwrap();
    let second = "nation=1\nname='playtest.race_b'";
    assert!(text.contains(second), "{text}");
    fs::write(&races, text.replace(second, "nation=2\nname='playtest.race_b'")).unwrap();
    let front = input.join(cs_profile::engine::front::FRONT_FILE);
    let text = fs::read_to_string(&front).unwrap();
    assert!(text.contains("nation_select='never'"), "{text}");
    fs::write(
        &front,
        text.replace("nation_select='never'", "nation_select='auto'"),
    )
    .unwrap();
    // The release's own nation select window has both nations' buttons and texts.
    let registry = fs::read_to_string(input.join(registry::ASSET_ID)).unwrap();
    assert!(registry.contains("[nation_select]\n"), "{registry}");
    if !registry.contains("[nation_confirm]\n") {
        add_window(input, "nation_confirm", "'centre'", &["ok", "cancel"], &["text"]);
    }
}

/// TST-042, GST-101, GST-102, GST-104A: on an older select window (no `start` or `create` control) each nation enters
/// the world. Nation 1 starts by Enter, returns through the exit menu and starts again by a click in its start
/// region; nation 2 has no select scene, so it starts by Enter and skips the click, naming why (GST-080, Q-2111).
#[test]
fn tst_042_world_entry_enters_each_nation_by_enter_and_by_a_start_region_click() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_select_or_create(&input);
        use_exit_menu(&input);
        use_start_region(&input);
        use_second_nation_without_a_scene(&input);
        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_world_entry(&release, &temp.path().join("report"), gpu).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        assert!(report.session_error.is_none());
        let [create, entry] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert!(create.passed, "{:#}", create.measured);
        assert!(entry.passed, "{:#}", entry.measured);
        let [first, second] = entry.measured["nations"].as_array().unwrap().as_slice() else {
            panic!("{:#}", entry.measured);
        };
        assert_eq!(
            (first["nation"].as_u64(), first["race"].as_u64()),
            (Some(1), Some(1))
        );
        assert_eq!(
            starts(first),
            [("enter", true), ("start_region", true)],
            "{first:#}"
        );
        let click = &first["starts"][1];
        let region = click["region"].as_array().unwrap();
        let viewport = [1024.0_f64, 768.0];
        for (edge, (fraction, size)) in region.iter().zip(
            [0.36_f64, 0.44, 0.64, 0.86]
                .into_iter()
                .zip([0, 1, 0, 1].map(|axis| viewport[axis])),
        ) {
            assert_eq!(edge.as_f64(), Some((fraction * size).floor()), "{click:#}");
        }
        assert_eq!(first["skipped"], json!([]), "{first:#}");
        assert!(first.get("left_in_world").is_none(), "{first:#}");

        assert_eq!(
            (second["nation"].as_u64(), second["race"].as_u64()),
            (Some(2), Some(2))
        );
        assert_eq!(starts(second), [("enter", true)], "{second:#}");
        let [skip] = second["skipped"].as_array().unwrap().as_slice() else {
            panic!("{second:#}");
        };
        assert_eq!(skip["start"], "start_region");
        assert!(
            skip["reason"]
                .as_str()
                .unwrap()
                .contains("nation 2 has no select scene"),
            "{second:#}"
        );
    });
}

/// TST-042, GST-101, GST-102: with the select bar's `start` control, the usual start is a click on it; the start
/// region's click still runs where the scene has one, and Enter is not run, naming why.
#[test]
fn tst_042_world_entry_clicks_the_start_control_and_the_start_region() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_exit_menu(&input);
        use_start_region(&input);
        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_world_entry(&release, &temp.path().join("report"), gpu).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        let (passed, entry) = world_entry(&report);
        assert!(passed, "{entry:#}");
        let [nation] = entry["nations"].as_array().unwrap().as_slice() else {
            panic!("{entry:#}");
        };
        assert_eq!(
            starts(nation),
            [("start", true), ("start_region", true)],
            "{nation:#}"
        );
        let [skip] = nation["skipped"].as_array().unwrap().as_slice() else {
            panic!("{nation:#}");
        };
        assert_eq!(skip["start"], "enter");
        assert!(
            skip["reason"].as_str().unwrap().contains("start control"),
            "{nation:#}"
        );
    });
}

/// TST-042, GST-080 (Q-2111): a nation without a select scene draws no slot or creation model, so the create step
/// creates the character, logs that the heading checks could not run, and passes.
#[test]
fn tst_042_gst_080_create_without_a_select_scene_logs_the_skipped_heading_checks() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let nations = input.join("tables/nations.toml");
        let text = fs::read_to_string(&nations).unwrap();
        let scene = "\nselect_scene='profile/front/scenes/smoke.toml'";
        assert!(text.contains(scene), "{text}");
        fs::write(&nations, text.replace(scene, "")).unwrap();

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        let [create] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert!(create.passed, "{:#}", create.measured);
        assert_eq!(create.measured["creation"], Value::Null);
        assert!(
            create.measured["headings_skipped"]
                .as_str()
                .is_some_and(|reason| reason.contains("no select scene")),
            "{:#}",
            create.measured
        );
    });
}

/// TST-042, GST-101, GST-104A: with `front.select.select_or_create` and a select window without `start` or `create`
/// controls, the create step opens create with Enter on the empty slot in view, and creates the character.
#[test]
fn tst_042_gst_104a_create_opens_with_a_start_on_an_empty_slot() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_select_or_create(&input);

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        assert!(report.session_error.is_none());
        let [create] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert_eq!((create.step, create.name), (1, "create"));
        assert!(create.passed, "{:#}", create.measured);
        assert_eq!(create.measured["opened_by"], "enter");
    });
}

/// TST-042, GST-010, GST-117: when the create window opens without the race's button, the create step fails at once,
/// naming the race, its nation and the layout the window opened with, rather than waiting for the control.
#[test]
fn tst_042_create_names_the_layout_that_lacks_the_race_button() {
    with_gpu(|gpu| {
        use cs_formats::layout;

        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let path = input.join("ui/smoke/character_create.cslayout");
        let mut create = layout::read(&fs::read(&path).unwrap()).unwrap();
        create.root.children.retain(|node| node.id != "race_1");
        fs::write(&path, layout::write(&create).unwrap()).unwrap();

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        let [create] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert!(!create.passed);
        let measured = create.measured.to_string();
        assert!(
            measured.contains(
                "character_create has no race_button.1 for race 1 of nation 1: the window opened with layout \\\"ui/smoke/character_create.cslayout\\\" of nation Some(1)"
            ),
            "{measured}"
        );
        assert!(!measured.contains("timed out"), "{measured}");
    });
}

/// GST-110, GST-117, GST-121 (#252): gives the synthetic release two creation stats, `grit` then `wits`, and 3 points
/// to spend on each creation row, so the default `front.create.checks` refuse create while points remain. The create
/// window gets a `stat_up` button and a help area (`stat_area`) for each. A stat's area lies below its button, except
/// for the stats in `covered`, whose area is laid over the whole button after it, so a press there reaches the area
/// and not the button, as a help area drawn across a stat's row does.
fn use_stat_points(input: &Path, covered: &[&str]) {
    use cs_formats::layout::{self, AreaKind, NodeKind};

    let stats = input.join(smoke::STATS);
    let text = fs::read_to_string(&stats).unwrap();
    fs::write(
        &stats,
        format!("{text}\n[[row]]\nid=11\nkey='grit'\n[[row]]\nid=12\nkey='wits'\n"),
    )
    .unwrap();
    fs::write(
        input.join("tables/creation_stats.toml"),
        "[[row]]\nid=11\nname='playtest.class'\nui_key='grit'\norder=1\n\
         [[row]]\nid=12\nname='playtest.class'\nui_key='wits'\norder=2\n",
    )
    .unwrap();
    let creation = input.join(smoke::CREATION);
    let text = fs::read_to_string(&creation).unwrap();
    assert_eq!(text.matches("base=[]\npoints=0").count(), 2, "{text}");
    fs::write(
        &creation,
        text.replace("base=[]\npoints=0", "base=[5,5]\npoints=3"),
    )
    .unwrap();
    let screens = input.join(cs_profile::engine::front::SCREENS_FILE);
    let text = fs::read_to_string(&screens).unwrap();
    fs::write(
        &screens,
        text.replacen(
            "[character_create]\n",
            "[character_create]\n'stat_up.{key}'='stat_{key}_up'\n'stat_area.{key}'='stat_{key}_area'\n\
             'stat_down.{key}'=''\n'stat_value.{key}'=''\n'stat_plain.{key}'=''\n'stat_favoured.{key}'=''\n",
            1,
        ),
    )
    .unwrap();

    let path = input.join("ui/smoke/character_create.cslayout");
    let mut create = layout::read(&fs::read(&path).unwrap()).unwrap();
    let template = create
        .root
        .children
        .iter()
        .find(|node| node.id == "create")
        .unwrap()
        .clone();
    for (key, left) in [("grit", 110), ("wits", 190)] {
        let mut button = template.clone();
        button.id = format!("stat_{key}_up");
        button.rect = [left, 60, left + 30, 90];
        let mut area = template.clone();
        area.id = format!("stat_{key}_area");
        area.kind = NodeKind::Area {
            area_kind: AreaKind::Name("help".into()),
        };
        area.children.clear();
        area.rect = if covered.contains(&key) {
            [left - 5, 55, left + 35, 95]
        } else {
            [left, 92, left + 30, 104]
        };
        create.root.children.extend([button, area]);
    }
    fs::write(&path, layout::write(&create).unwrap()).unwrap();
}

/// TST-042 step 1, GST-117, GST-121, Q-2642 (#252): on a release whose create screen refuses while stat points remain,
/// the create step spends them with the stats' `stat_up` buttons before `create`, one at a time over the stats in
/// `order` within `creation_stat_limits`: grit may take at most 1 and wits needs at least 1, so of the 3 points grit
/// takes 1 and wits 2, and the character is created.
#[test]
fn tst_042_gst_121_create_spends_the_stat_points_before_create() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_stat_points(&input, &[]);
        fs::write(
            input.join("tables/creation_stat_limits.toml"),
            "[[row]]\nid=11\nmax_points=1\n[[row]]\nid=12\nmin_points=1\n",
        )
        .unwrap();

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
        let [create] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert!(create.passed, "{:#}", create.measured);
        assert_eq!(
            create.measured["stat_points"],
            json!({"points": 3, "spent": {"grit": 1, "wits": 2}}),
            "{:#}",
            create.measured
        );
    });
}

/// The create step's error, for a step that failed with one.
fn create_error(report: &cs_client::capture::SmokeReport) -> &str {
    let [create] = report.steps.as_slice() else {
        panic!("{report:#?}");
    };
    assert!(!create.passed);
    create.measured["error"]
        .as_str()
        .unwrap_or_else(|| panic!("{:#}", create.measured))
}

/// TST-042 step 1, Q-2642 (#252): a press on grit's button reaches the help area laid over it, so the button spends
/// nothing while grit is below its limit and points are left. The step fails at once, naming the button, the places
/// pressed and the area over each, and wits, whose button works, takes none of grit's share.
#[test]
fn tst_042_q2642_create_fails_on_a_dead_stat_button_while_another_works() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_stat_points(&input, &["grit"]);

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        let error = create_error(&report);
        assert!(
            error.contains(
                "stat_up.grit spent nothing while grit was below its limit and 3 of the row's 3 stat points remained"
            ),
            "{error}"
        );
        assert_eq!(
            error.matches("\"under\":[\"stat_grit_area\"]").count(),
            3,
            "{error}"
        );
        assert!(error.ends_with("spent {\"grit\":0,\"wits\":0}"), "{error}");
        assert!(!error.contains("stat_up.wits"), "{error}");
        assert!(!error.contains("timed out"), "{error}");
    });
}

/// TST-042 step 1, GST-121, Q-2642 (#252): with no `stat_up` press spending anything, the create step fails on the
/// first stat's button, naming the points left and what lies over the button, instead of pressing `create` and
/// waiting out the slot.
#[test]
fn tst_042_gst_121_create_names_the_stat_buttons_that_spend_nothing() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        use_stat_points(&input, &["grit", "wits"]);

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        let error = create_error(&report);
        assert!(
            error.contains("stat_up.grit spent nothing while grit was below its limit and 3 of the row's 3"),
            "{error}"
        );
        assert!(error.contains("stat_grit_area"), "{error}");
        assert!(!error.contains("stat_up.wits"), "{error}");
        assert!(!error.contains("timed out"), "{error}");
    });
}

/// TST-042 step 1, GST-121, GST-123 (#252): a create the client refuses with a box fails the create step at once,
/// naming the box, rather than after the wait for the character in its slot. Here the profile's name rule forbids a
/// letter of the step's character name.
#[test]
fn tst_042_gst_121_create_names_the_box_that_refuses_it() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let strings = input.join("profile/strings.toml");
        assert!(!strings.exists());
        fs::write(strings, "[name]\nforbidden = 'y'\n").unwrap();
        enable_profile_part(&input, "strings");

        let release = build_release(&input, &temp.path().join("store"));
        let report = run_smoke_create(&release, &temp.path().join("report"), gpu).unwrap();
        let [create] = report.steps.as_slice() else {
            panic!("{report:#?}");
        };
        assert!(!create.passed);
        let measured = create.measured.to_string();
        assert!(
            measured.contains("create was refused with the \\\"create.name_forbidden\\\" box"),
            "{measured}"
        );
        assert!(!measured.contains("timed out"), "{measured}");
    });
}

/// TST-042A, LAY-040: a task bar whose registry entry gives a layout per nation is the character's nation's window;
/// the bottom bar step finds and measures it.
#[test]
fn tst_042a_bottom_bar_measures_a_task_bar_with_a_layout_per_nation() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let path = input.join(registry::ASSET_ID);
        let text = fs::read_to_string(&path).unwrap();
        let shared = "[task_bar]\nlayout = \"ui/hud/task_bar.cslayout\"\n";
        assert!(text.contains(shared), "{text}");
        fs::write(
            &path,
            text.replace(
                shared,
                "[task_bar]\nlayout = { \"1\" = \"ui/hud/task_bar.cslayout\" }\n",
            ),
        )
        .unwrap();
        let report = run_case(gpu, &input, &temp);
        let bar = report.steps.iter().find(|step| step.step == 9).unwrap();
        assert!(bar.passed, "{:#}", bar.measured);
        assert_eq!(bar.measured["layout"], "ui/hud/task_bar.cslayout");
        assert_eq!(bar.measured["nation"], 1);
        assert!(
            bar.measured["sizes"]
                .as_array()
                .is_some_and(|sizes| !sizes.is_empty())
        );
    });
}

#[test]
fn tst_042_rule_fallback_fails_skill_step() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let manifest = input.join(cs_profile::MANIFEST_ID);
        let mut profile: toml::Table = fs::read_to_string(&manifest).unwrap().parse().unwrap();
        // The client only installs scripted rules for profiles newer than API 1.0.
        profile["profile_api"] = cs_profile::PROFILE_API.to_string().into();
        profile["parts"]["rules"]
            .as_array_mut()
            .unwrap()
            .push("skill_timing".into());
        fs::write(manifest, toml::to_string(&profile).unwrap()).unwrap();
        let rule_path = "profile/rules/smoke_timing.luau";
        fs::write(
            input.join(rule_path),
            "return { skill_timing = function() error('synthetic timing failure') end }",
        )
        .unwrap();
        let descriptor = input.join("package.toml");
        let mut package: toml::Table = fs::read_to_string(&descriptor).unwrap().parse().unwrap();
        // Rule chunks default to server-only assets. Cast timing runs on both hosts.
        package["roles"]
            .as_table_mut()
            .unwrap()
            .insert("both".into(), toml::Value::Array(vec![rule_path.into()]));
        fs::write(descriptor, toml::to_string(&package).unwrap()).unwrap();

        let report = run_case(gpu, &input, &temp);
        assert_only_failed_step(&report, 4);
        let step = &report.steps[3];
        assert_eq!(step.measured["skill_confirmed"], true);
        assert_eq!(step.measured["self_stats_move_speed"], 150);
        let fallbacks = step.measured["rule_fallbacks"].as_array().unwrap();
        assert!(!fallbacks.is_empty());
        for row in fallbacks {
            assert_eq!(row["rule"], "skill_timing");
            assert!(
                row["reason"]
                    .as_str()
                    .unwrap()
                    .contains("synthetic timing failure")
            );
            assert!(row["count"].as_u64().unwrap() > 0);
        }
        let dir = temp.path().join("report");
        assert!(dir.join(step.frame.as_ref().unwrap()).is_file());
        let log = fs::read_to_string(dir.join("smoke.log")).unwrap();
        let logged: Vec<_> = log
            .lines()
            .filter(|line| line.contains("skill_timing") && line.contains("using the default rule"))
            .collect();
        let recorded: u64 = fallbacks.iter().map(|row| row["count"].as_u64().unwrap()).sum();
        assert_eq!(recorded, logged.len() as u64);
        for thread in ["playtest-smoke", "smoke-server"] {
            assert!(
                logged.iter().any(|line| line.contains(thread)),
                "missing {thread} fallback in {log}"
            );
        }
    });
}

#[test]
fn tst_042_unresolved_front_role_fails_creation_step() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let screens = input.join(cs_profile::engine::front::SCREENS_FILE);
        let text = fs::read_to_string(&screens).unwrap();
        fs::write(
            screens,
            text.replace("description=''", "description='missing/description'"),
        )
        .unwrap();

        let report = run_case(gpu, &input, &temp);
        assert_only_failed_step(&report, 1);
        let step = &report.steps[0];
        assert_eq!(
            step.measured["unresolved_paths"],
            json!([
                {"window": "character_create", "role": "description", "path": "missing/description"},
                {"window": "character_create", "role": "description", "path": "missing/description"},
            ])
        );
        let races = step.measured["result"].as_array().unwrap();
        assert_eq!(races.len(), 2);
        assert!(races.iter().all(|race| race["passed"] == true));
        let dir = temp.path().join("report");
        assert!(dir.join(step.frame.as_ref().unwrap()).is_file());
        let log = fs::read_to_string(dir.join("smoke.log")).unwrap();
        assert!(log.contains("front-end control path did not resolve"));
        assert!(log.contains("missing/description"));
    });
}

/// TST-042 (#77): with ground the player cannot climb across the current heading within the speed run's distance
/// and no character around, the movement-speed step turns to a heading the local movement covers in full and
/// measures the full buffed speed on its first run.
#[test]
fn tst_042_speed_run_turns_away_from_ground_the_player_cannot_climb() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        // A cliff 20 m high rises over the 3 m cell from z = 81 m, across the whole field: 3 m beyond the spawn
        // area the attack step walks to, inside the 9 m the buffed run covers straight on.
        let terrain_id = input.join("terrain/synthetic.terrain.toml");
        let terrain = fs::read_to_string(&terrain_id).unwrap();
        let raised = terrain.replace("range = [0.0, 1.0]", "range = [0.0, 20.0]");
        assert_ne!(raised, terrain, "the synthetic terrain names its height range");
        fs::write(&terrain_id, raised).unwrap();
        let heights: Vec<u8> = (0..33)
            .flat_map(|z| {
                let height: f32 = if z >= 28 { 20.0 } else { 0.0 };
                std::iter::repeat_n(height.to_le_bytes(), 33).flatten()
            })
            .collect();
        fs::write(input.join("world-inputs/height.f32"), heights).unwrap();

        let report = run_case(gpu, &input, &temp);
        let speed = &report.steps[3];
        assert!(speed.passed, "{speed:#?}");
        let measured = &speed.measured;
        let heading = &measured["run_heading"];
        assert_eq!(heading["static_checked"], true, "{heading:#}");
        assert_eq!(heading["heading_blockers"], json!([]), "{heading:#}");
        assert_eq!(heading["heading_reached"], true, "{heading:#}");
        // The heading the attack step left the player facing reaches the cliff within the run's 9 m.
        let checks = heading["heading_checks"].as_array().unwrap();
        let first = &checks[0]["blocked_by"];
        assert_eq!(first[0]["kind"], "terrain", "{heading:#}");
        assert!(first[0]["metres"].as_f64().unwrap() < 9.0, "{heading:#}");
        assert!(
            heading["turned_degrees"].as_f64().unwrap().abs() >= 29.9,
            "{heading:#}"
        );
        assert_eq!(checks.last().unwrap()["blocked_by"], json!([]), "{heading:#}");
        // The first run is the measured one, and it never stops.
        assert_eq!(measured["blocked_at"], Value::Null, "{measured:#}");
        assert_eq!(measured["blocked_runs"], json!([]), "{measured:#}");
        assert_eq!(measured["still_frames"], 0, "{measured:#}");
        let expected = measured["expected_mps"].as_f64().unwrap();
        assert!((expected - 4.5).abs() < 1e-4, "{measured:#}");
        let run = measured["measured_mps"].as_f64().unwrap();
        assert!((run - expected).abs() < 0.05, "{measured:#}");
    });
}

/// TST-042 step 2: with the zone's start facing its near edge, a walk and run straight on would stop at the edge and
/// stand in the idle clip for the rest of the run. Each measured window first turns to a heading clear for its
/// distance, so the step measures the full walk and run. The movement-speed step closes the skills window its cast
/// opened, so the windows step finds it closed and opens it with one press.
#[test]
fn tst_042_walk_and_run_turn_away_from_the_zone_edge() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        // 20 m from the zone's edge and facing it: the 7.5 m walk fits, the 15 m run after it does not.
        let zone = input.join(smoke::ZONE_FILE);
        let text = fs::read_to_string(&zone).unwrap();
        let facing_edge = text.replace(
            "start={position=[40,0,8],heading=0}",
            "start={position=[40,0,20],heading=3.14159}",
        );
        assert_ne!(facing_edge, text, "the synthetic zone names its start");
        fs::write(&zone, facing_edge).unwrap();

        let report = run_case(gpu, &input, &temp);
        let motion = &report.steps[1];
        assert!(motion.passed, "{motion:#?}");
        let walk = &motion.measured["walk"];
        assert_eq!(walk["heading"]["turned_degrees"], json!(0.0), "{walk:#}");
        let run = &motion.measured["run"];
        let heading = &run["heading"];
        assert_eq!(heading["static_checked"], true, "{heading:#}");
        assert_eq!(heading["heading_reached"], true, "{heading:#}");
        let checks = heading["heading_checks"].as_array().unwrap();
        // Straight on, the ground at the edge stops the run within its 15 m.
        let ahead = &checks[0]["blocked_by"][0];
        assert!(
            ["terrain", "zone_edge"].contains(&ahead["kind"].as_str().unwrap()),
            "{heading:#}"
        );
        assert!(ahead["metres"].as_f64().unwrap() < 15.0, "{heading:#}");
        assert!(
            heading["turned_degrees"].as_f64().unwrap().abs() >= 29.9,
            "{heading:#}"
        );
        assert_eq!(run["blocked_at"], Value::Null, "{run:#}");
        assert_eq!(run["mismatched_frames"], 0, "{run:#}");

        let speed = &report.steps[3];
        assert!(speed.passed, "{speed:#?}");
        assert_eq!(
            speed.measured["skills_window_closed_by"], "same toggle",
            "{speed:#?}"
        );
        let windows = &report.steps[4].measured;
        let skills: Vec<_> = windows["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|attempt| attempt["window"] == "skills")
            .collect();
        assert_eq!(skills.len(), 1, "{windows:#}");
        assert_eq!(skills[0]["was_open"], false, "{windows:#}");
        assert_eq!(skills[0]["opened"], true, "{windows:#}");
        assert!(report.passed(), "{report:#?}");
    });
}

/// TST-042 step 5 (Q-1239): a window already open when the step starts, as HUD-150's minimap shown at world entry,
/// is closed by its toggle's first press and opened by a second, with no failure.
#[test]
fn tst_042_step_five_presses_a_toggle_again_for_a_window_already_open() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let hud = input.join("profile/hud.toml");
        let text = fs::read_to_string(&hud).unwrap();
        fs::write(&hud, format!("minimap.start_visible=true\n{text}")).unwrap();

        let report = run_case(gpu, &input, &temp);
        let windows = &report.steps[4];
        let minimap: Vec<_> = windows.measured["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|attempt| attempt["input"] == "btn_minimap")
            .cloned()
            .collect();
        assert_eq!(
            minimap,
            json!([
                {"window": "minimap", "input": "btn_minimap", "action": "Window", "press": 1, "was_open": true,
                 "opened": false, "closed_by": "same toggle"},
                {"window": "minimap", "input": "btn_minimap", "action": "Window", "press": 2, "was_open": false,
                 "opened": true, "closed_by": "same toggle"},
            ])
            .as_array()
            .unwrap()
            .as_slice(),
            "{windows:#?}"
        );
        assert_eq!(windows.measured["failures"], json!([]), "{windows:#?}");
        assert!(windows.passed, "{windows:#?}");
    });
}

/// TST-042 (#106): an IWN-033 status warning row with `box` opens an OK box (UIS-051) when the speed step's
/// preparation raises the level, and a focused box keeps the keys (Q-1842). The step closes it with a click on its
/// OK control, as a player does, before its first input, names it in `dismissed_boxes`, and the cast goes out.
#[test]
fn tst_042_speed_step_closes_an_open_ok_box_before_its_input() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        // The skill needs level 2, which the step's preparation grants with a level change.
        let skill = input.join(smoke::SPEED_SKILL);
        let text = fs::read_to_string(&skill).unwrap();
        let gated = text.replace("page=3\nrequired=1", "page=0\nrequired=2");
        assert_ne!(gated, text, "the synthetic skill names its page and requirement");
        fs::write(skill, gated).unwrap();
        let strings = input.join("strings/en/playtest.toml");
        let text = fs::read_to_string(&strings).unwrap();
        fs::write(
            strings,
            format!("{text}\n'playtest.box_warning'='Practice warning'\n"),
        )
        .unwrap();
        let items = input.join(smoke::ICON_SETTINGS);
        let text = fs::read_to_string(&items).unwrap();
        fs::write(
            items,
            format!(
                "{text}iwn.status.warnings=[{{ when='level >= 2', text='playtest.box_warning', box=true }}]\n"
            ),
        )
        .unwrap();

        let report = run_case(gpu, &input, &temp);
        let speed = &report.steps[3];
        assert!(speed.passed, "{speed:#?}");
        let measured = &speed.measured;
        assert_eq!(prepared(measured, 1)["command"], json!("level 2"), "{measured:#}");
        assert_eq!(
            measured["dismissed_boxes"],
            json!(["Practice warning"]),
            "{measured:#}"
        );
        assert_eq!(measured["skill_confirmed"], true, "{measured:#}");
        assert!(report.passed(), "{report:#?}");
    });
}

fn assert_only_failed_step(report: &cs_client::capture::SmokeReport, step: usize) {
    assert!(!report.passed());
    assert!(report.session_error.is_none(), "{report:#?}");
    assert_eq!(report.steps.len(), 14);
    for reading in &report.steps {
        assert_eq!(reading.passed, reading.step != step, "{reading:#?}");
        if reading.step != step {
            assert!(reading.measured.get("rule_fallbacks").is_none());
            assert!(reading.measured.get("unresolved_paths").is_none());
        }
    }
}

#[test]
fn t_tst_042_status_tab_window_audit() {
    with_gpu(run_status_tab_cases);
}

#[test]
fn t_tst_042_subbar_minimap_toggle() {
    with_gpu(run_subbar_minimap_cases);
}

#[test]
fn t_tst_042_subbar_buttons_press_while_the_bar_is_shown() {
    with_gpu(run_subbar_only_window_case);
}

#[test]
fn t_tst_042_window_past_an_edge_by_its_own_layout_origin_warns() {
    with_gpu(run_own_origin_cases);
}

/// TST-042 step 5 (Q-1844, MAP-126): the chat window, anchored on the task bar with `place.anchor.offset` equal to
/// its layout root's negative x, sits that far past the left edge and passes with a warning. Placed 4 px past the
/// edge by an offset its layout's origin (−2) does not match, or 2 px past by an offset with no layout origin behind
/// it, it fails.
fn run_own_origin_cases(gpu: &GpuDevice) {
    for (origin, offset, passes) in [(-2, -2, true), (-2, -4, false), (0, -2, false)] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let registry = input.join(registry::ASSET_ID);
        let chat = "[chat]\nlayout = \"ui/hud/chat.cslayout\"\n";
        let text = fs::read_to_string(&registry).unwrap();
        assert!(text.contains(chat), "missing chat entry");
        fs::write(
            &registry,
            text.replace(
                chat,
                &format!(
                    "{chat}place = {{anchor={{edge='top-left',after='task_bar',offset=[{offset},0]}}}}\n"
                ),
            ),
        )
        .unwrap();
        let layout_path = input.join("ui/hud/chat.cslayout");
        let mut layout = cs_formats::layout::read(&fs::read(&layout_path).unwrap()).unwrap();
        layout.root.rect[0] = origin;
        fs::write(&layout_path, cs_formats::layout::write(&layout).unwrap()).unwrap();

        let report = run_case(gpu, &input, &temp);
        let windows = report.steps.get(4).unwrap();
        assert_eq!(windows.passed, passes, "{origin} {offset}: {windows:#?}");
        let measured = &windows.measured;
        let chat_rows = |field: &str| -> Vec<Value> {
            measured[field]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["window"] == "chat")
                .cloned()
                .collect()
        };
        let warnings = chat_rows("warnings");
        let failures = chat_rows("failures");
        if passes {
            assert_eq!(failures, Vec::<Value>::new());
            assert_eq!(warnings.len(), 1, "{warnings:#?}");
            let warning = &warnings[0];
            assert_eq!(warning["axis"], "x");
            assert_eq!(warning["overhang_px"], 2);
            assert_eq!(warning["anchor_offset"], -2);
            assert_eq!(warning["rect"][0], -2);
            assert_eq!(
                warning["warning"],
                "window placed past viewport edge by its layout's own origin"
            );
        } else {
            assert_eq!(warnings, Vec::<Value>::new());
            assert_eq!(failures.len(), 1, "{failures:#?}");
            assert_eq!(failures[0]["axis"], "x");
            assert_eq!(failures[0]["rect"][0], offset);
        }
    }
}

/// HLP-021: `command_list` is reachable only from a sub task bar button. The opener's own attempt closes the bar
/// again, so each sub-bar button is pressed after the bar is reopened by the opener's input.
fn run_subbar_only_window_case(gpu: &GpuDevice) {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("data");
    smoke::generate(&input).unwrap();
    let hud = input.join("profile/hud.toml");
    let mut hud_profile: toml::Table = fs::read_to_string(&hud).unwrap().parse().unwrap();
    let ids = hud_profile["windows"]["task_bar"]["ids"].as_table_mut().unwrap();
    for id in ["base_menu", "btn_menu"] {
        ids.insert(id.into(), format!("base_task00/base_right/{id}").into());
    }
    let buttons = hud_profile["taskbar"]["buttons"].as_array_mut().unwrap();
    // No main-bar button and no key opens the command list.
    buttons.retain(|button| button["control"].as_str() != Some("btn_hotkey"));
    buttons.push(
        toml::from_str::<toml::Table>("control='btn_menu'\naction='window'\narg='task_bar_sub'")
            .unwrap()
            .into(),
    );
    fs::write(hud, toml::to_string(&hud_profile).unwrap()).unwrap();
    fs::write(
        input.join("profile/ui/helper.toml"),
        "
[hlp.subbar]
buttons=[
  {control='commands_switch',action='window',arg='command_list'},
  {control='bag_switch',action='window',arg='inventory'},
]
",
    )
    .unwrap();
    enable_profile_part(&input, "helper_ui");
    let registry = input.join(registry::ASSET_ID);
    let subbar = "[task_bar_sub]\nlayout = \"ui/hud/task_bar_sub.cslayout\"";
    let text = fs::read_to_string(&registry).unwrap();
    assert!(text.contains(subbar), "missing subbar entry");
    fs::write(
        registry,
        text.replace(
            subbar,
            "[task_bar_sub]\nlayout='ui/smoke/subbar.cslayout'\nstyles=['hide_on_move']",
        ),
    )
    .unwrap();
    fs::write(
        input.join("ui/smoke/subbar.cslayout"),
        "
format=1
design_size=[1024,768]
[root]
id='subbar'
kind='window'
rect=[100,300,240,420]
[[root.children]]
id='base_head'
kind='window'
rect=[0,0,0,0]
[[root.children]]
id='img_head_strip'
kind='image'
rect=[0,0,0,0]
[[root.children]]
id='commands_switch'
kind='button'
rect=[10,20,130,50]
[[root.children]]
id='bag_switch'
kind='button'
rect=[10,70,130,100]
",
    )
    .unwrap();

    let report = run_case(gpu, &input, &temp);
    let windows = &report.steps[4];
    let attempts = windows.measured["attempts"].as_array().unwrap();
    let position = |input: &str| attempts.iter().position(|row| row["input"] == input).unwrap();
    let attempt = |input: &str| &attempts[position(input)];
    assert_eq!(attempt("btn_menu")["window"], "task_bar_sub");
    assert_eq!(attempt("btn_menu")["opened"], true);
    assert_eq!(attempt("btn_menu")["closed_by"], "same toggle");
    let list = attempt("commands_switch");
    assert_eq!(list["window"], "command_list");
    assert_eq!(list["was_open"], false);
    assert_eq!(list["opened"], true, "{windows:#?}");
    assert_eq!(list["closed_by"], "same toggle");
    // The bag can cover its own button, so it may close by another player input.
    assert_eq!(attempt("bag_switch")["opened"], true);
    assert!(attempt("bag_switch")["closed_by"].is_string());
    assert!(position("btn_menu") < position("commands_switch"));
    assert_eq!(windows.measured["failures"], json!([]));
    assert!(windows.passed, "{windows:#?}");
}

fn run_subbar_minimap_cases(gpu: &GpuDevice) {
    for action in ["window", "window_open"] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let hud = input.join("profile/hud.toml");
        let text = fs::read_to_string(&hud).unwrap();
        let mut hud_profile: toml::Table = text.parse().unwrap();
        let ids = hud_profile["windows"]["task_bar"]["ids"].as_table_mut().unwrap();
        for id in ["base_menu", "btn_menu"] {
            ids.insert(id.into(), format!("base_task00/base_right/{id}").into());
        }
        let buttons = hud_profile["taskbar"]["buttons"].as_array_mut().unwrap();
        buttons.retain(|button| {
            !matches!(
                button["control"].as_str().unwrap(),
                "btn_globalmap" | "btn_minimap" | "btn_hotkey" | "btn_clan"
            )
        });
        buttons.push(
            toml::from_str::<toml::Table>("control='btn_06'\naction='window'\narg='task_bar_sub'")
                .unwrap()
                .into(),
        );
        fs::write(hud, toml::to_string(&hud_profile).unwrap()).unwrap();
        fs::write(
            input.join("profile/ui/helper.toml"),
            format!(
                "
[hlp.subbar]
buttons=[
  {{control='atlas',action='window_open',arg='world_map'}},
  {{control='map_switch',action='{action}',arg='minimap'}},
  {{control='commands_switch',action='window',arg='command_list'}},
  {{control='clan_switch',action='window',arg='clan'}},
]
"
            ),
        )
        .unwrap();
        enable_profile_part(&input, "helper_ui");

        let registry = input.join(registry::ASSET_ID);
        let text = fs::read_to_string(&registry).unwrap().replace(
            "[minimap]\nlayout = \"ui/hud/minimap.cslayout\"",
            "[minimap]\nlayout = \"ui/hud/minimap.cslayout\"\nstyles=['never_focus','keep_on_hide_all']\nsave_position=true\nplace={anchor={after='hp_bar',edge='bottom-left'}}",
        );
        let subbar = "[task_bar_sub]\nlayout = \"ui/hud/task_bar_sub.cslayout\"";
        assert!(
            text.contains(subbar),
            "missing subbar entry in {}",
            registry.display()
        );
        fs::write(
            registry,
            text.replace(
                subbar,
                "[task_bar_sub]\nlayout='ui/smoke/subbar.cslayout'\nstyles=['hide_on_move']",
            ),
        )
        .unwrap();
        let map = input.join("ui/smoke/world_map.cslayout");
        let minimap = input.join("ui/hud/minimap.cslayout");
        let mut world_map = cs_formats::layout::read(&fs::read(&map).unwrap()).unwrap();
        let mut mini = cs_formats::layout::read(&fs::read(&minimap).unwrap()).unwrap();
        let mut close = mini
            .root
            .children
            .iter()
            .find(|node| node.id == "btn_minimize")
            .unwrap()
            .clone();
        close.id = "btn_close".into();
        world_map.root.children.push(close);
        fs::write(map, cs_formats::layout::write(&world_map).unwrap()).unwrap();
        // The subbar covers the minimize control, while its own buttons remain below the minimap.
        mini.root.rect[3] = 240;
        let minimize = mini
            .root
            .children
            .iter_mut()
            .find(|node| node.id == "btn_minimize")
            .unwrap();
        minimize.rect = [20, 150, 42, 169];
        if let cs_formats::layout::NodeKind::Button { hit, .. } = &mut minimize.kind {
            *hit = Some(minimize.rect);
        }
        fs::write(minimap, cs_formats::layout::write(&mini).unwrap()).unwrap();
        fs::write(
            input.join("ui/smoke/subbar.cslayout"),
            "
format=1
design_size=[1024,768]
[root]
id='subbar'
kind='window'
rect=[0,190,138,700]
[[root.children]]
id='base_head'
kind='window'
rect=[0,190,0,190]
[[root.children]]
id='img_head_strip'
kind='image'
rect=[0,190,0,190]
[[root.children]]
id='atlas'
kind='button'
rect=[10,270,130,300]
[[root.children]]
id='map_switch'
kind='button'
rect=[10,350,130,380]
[[root.children]]
id='commands_switch'
kind='button'
rect=[10,390,130,420]
[[root.children]]
id='clan_switch'
kind='button'
rect=[10,430,130,460]
",
        )
        .unwrap();

        let report = run_case(gpu, &input, &temp);
        let windows = &report.steps[4];
        let attempts = windows.measured["attempts"].as_array().unwrap();
        let attempt = |input: &str| attempts.iter().find(|row| row["input"] == input).unwrap();
        assert_eq!(attempt("atlas")["closed_by"], "close control");
        assert_eq!(windows.passed, action == "window", "{windows:#?}");
        assert_eq!(attempt("map_switch")["opened"], true);
        assert_eq!(
            attempt("map_switch")["closed_by"].as_str(),
            (action == "window").then_some("same toggle")
        );
        assert_eq!(attempt("commands_switch")["opened"], true);
        assert_eq!(attempt("commands_switch")["closed_by"], "same toggle");
        assert_eq!(attempt("clan_switch")["opened"], true);
        assert_eq!(attempt("clan_switch")["tab"], "clan");
        assert_eq!(attempt("clan_switch")["closed_by"], "Escape");
        assert_eq!(attempt("KeyN")["was_open"], false);
        assert_eq!(attempt("KeyN")["closed_by"], "same toggle");
        assert_eq!(
            windows.measured["failures"],
            if action == "window" {
                json!([])
            } else {
                json!([{"window": "minimap", "input": "map_switch", "error": "window did not close by player input"}])
            }
        );
    }
}

#[test]
fn tst_044_five_no_drops_warn_and_pass() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate_with_drops(&input, smoke::DropScenario::Never).unwrap();
        let report = run_case(gpu, &input, &temp);
        assert!(report.passed(), "{report:#?}");
        let attack = &report.steps[2].measured;
        let kills = attack["kills"].as_array().unwrap();
        assert_eq!(kills.len(), 5);
        let mut targets = std::collections::BTreeSet::new();
        for kill in kills {
            assert_no_drop(kill);
            assert_eq!(kill["template"], 1);
            assert!(targets.insert(kill["target"].as_u64().unwrap()));
            // TST-042 (#83): each kill fights what the target key selected, its own choice or the key's adopted.
            let selection = &kill["selection"];
            assert!(selection["adopted_key_target"].is_boolean(), "{selection:#}");
            if selection["key_pressed"] == true {
                assert_eq!(
                    selection["key_selected"]["entity"], kill["target"],
                    "{selection:#}"
                );
            }
        }
        let named: Vec<_> = kills
            .iter()
            .map(|kill| json!({"target": kill["target"], "template": kill["template"]}))
            .collect();
        assert_eq!(attack["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(attack["warnings"][0]["kills"], json!(named));
    });
}

#[test]
fn tst_044_no_drop_then_bundle_passes_without_warning() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate_with_drops(&input, smoke::DropScenario::Retry).unwrap();
        let report = run_case(gpu, &input, &temp);
        assert!(report.passed(), "{report:#?}");
        let attack = &report.steps[2].measured;
        let kills = attack["kills"].as_array().unwrap();
        assert_eq!(kills.len(), 2);
        assert_no_drop(&kills[0]);
        assert_eq!(kills[0]["template"], 1);
        assert_eq!(kills[1]["template"], 2);
        assert_eq!(kills[1]["outcome"], "bundle");
        assert!(kills[1]["bundle"].as_u64().is_some());
        assert_eq!(kills[1]["bundle_shown"], true);
        assert!((0.0..=5.0).contains(&kills[1]["seconds_to_show"].as_f64().unwrap()));
        assert_eq!(kills[1]["loot_available"]["bundle"], kills[1]["bundle"]);
        assert_eq!(attack["warnings"], json!([]));
        assert_eq!(attack["target"], kills[1]["target"]);
        for field in [
            "initial_distance_metres",
            "target_reach_radius",
            "chase_enabled",
            "moving_after_strike",
            "move_corrections",
            "last_move_correction",
        ] {
            assert!(kills[0].get(field).is_some(), "first kill missing {field}");
            assert_eq!(
                attack.get(field).unwrap(),
                kills[1].get(field).unwrap(),
                "final measurement for {field}"
            );
        }
    });
}

#[test]
fn tst_044_rolled_bundle_missing_from_world_fails() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let release = build_release(&input, &temp.path().join("store"));
        let dir = temp.path().join("report");
        let report = run_smoke_without_item_spawns(&release, &dir, gpu).unwrap();
        assert_eq!(
            report
                .steps
                .iter()
                .filter(|step| !step.passed)
                .map(|step| step.step)
                .collect::<Vec<_>>(),
            [3],
            "{report:#?}"
        );
        let attack = &report.steps[2];
        let kills = attack.measured["kills"].as_array().unwrap();
        assert_eq!(kills.len(), 1);
        let kill = &kills[0];
        assert_eq!(kill["outcome"], "bundle");
        assert!(kill["bundle"].as_u64().is_some());
        assert_eq!(
            kill["loot_available"],
            json!({"bundle": kill["bundle"], "corpse": kill["target"]})
        );
        assert_eq!(kill["bundle_shown"], false);
        assert!(kill["seconds_to_show"].is_null());
        assert_eq!(attack.measured["warnings"], json!([]));
        assert!(dir.join(attack.frame.as_ref().unwrap()).is_file());
    });
}

/// TST-042 (#83): with `target_nearest_enemy` unbound, the attack step selects its target by a left click on a
/// point where the client's own pick selects it, and the step passes.
#[test]
fn tst_042_attack_selects_by_a_pick_confirmed_click_without_the_target_key() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let bindings = input.join(cs_profile::engine::controls::BINDINGS_FILE);
        let text = fs::read_to_string(&bindings).unwrap();
        let unbound = text.replace("[[bind]]\naction='target_nearest_enemy'\nkeys=['KeyZ']\n", "");
        assert_ne!(unbound, text, "the synthetic bindings name target_nearest_enemy");
        fs::write(bindings, unbound).unwrap();
        // The synthetic model's own LOD table culls it from about 15 m: the orbit camera starts close enough for
        // the target, 10 m from the player, to be drawn, as a player clicks the model shown.
        let controls = input.join(cs_profile::engine::controls::CONTROLS_FILE);
        let config = fs::read_to_string(&controls).unwrap();
        fs::write(
            controls,
            format!("{config}\n[camera]\norbit.distance_start=2.0\n"),
        )
        .unwrap();

        let report = run_case(gpu, &input, &temp);
        let attack = &report.steps[2];
        assert!(attack.passed, "{attack:#?}");
        let kills = attack.measured["kills"].as_array().unwrap();
        assert!(!kills.is_empty(), "{attack:#?}");
        let selection = &kills[0]["selection"];
        assert_eq!(selection["key_pressed"], false, "{selection:#}");
        assert_eq!(selection["clicked"], true, "{selection:#}");
        assert_eq!(selection["point_source"], "pick", "{selection:#}");
        assert_eq!(selection["press_reached_world"], true, "{selection:#}");
        assert_eq!(
            selection["after_click"]["entity"], kills[0]["target"],
            "{selection:#}"
        );
        let tried = selection["pick_candidates"].as_array().unwrap();
        let last = tried.last().unwrap();
        assert_eq!(last["point"], selection["click_point"], "{selection:#}");
        assert_eq!(last["lands_on"], kills[0]["target"], "{selection:#}");
        assert_eq!(last["selects"], true, "{selection:#}");
    });
}

fn assert_no_drop(kill: &Value) {
    assert_eq!(kill["died"], true);
    assert_eq!(kill["outcome"], "no_drop");
    assert!(kill["bundle"].is_null());
    assert_eq!(kill["bundle_shown"], false);
    assert!(kill["seconds_to_show"].is_null());
    assert!(kill["loot_available"].is_null());
}

fn with_gpu(run: fn(&GpuDevice)) {
    let gpu =
        GpuDevice::headless().unwrap_or_else(|error| panic!("off-screen renderer setup failed: {error}"));
    std::thread::Builder::new()
        .name("playtest-smoke".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || run(&gpu))
        .unwrap()
        .join()
        .unwrap();
}

fn run_status_tab_cases(gpu: &GpuDevice) {
    for ignores_escape in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let hud = input.join("profile/hud.toml");
        let text = fs::read_to_string(&hud).unwrap();
        fs::write(
            hud,
            text.replace(
                "taskbar.buttons=[",
                "taskbar.buttons=[\n{control='btn_06',action='window_open',arg='status'},",
            ),
        )
        .unwrap();

        let registry = input.join(registry::ASSET_ID);
        let mut text = fs::read_to_string(&registry).unwrap().replace(
            "[status]\nlayout = \"ui/hud/status.cslayout\"\nplace = 'centre'",
            "[status]\nlayout = \"ui/hud/status.cslayout\"\nplace = 'centre'\nslide={from='left',speed=1200,min_step=2}",
        );
        text.push_str("\n[status_page]\nlayout='ui/hud/status.cslayout'\nplace='centre'\n");
        if ignores_escape {
            // A page with exclusive mouse input blocks every later taskbar click until it hides.
            text.push_str("styles=['ignores_escape','exclusive_mouse']\n");
        }
        fs::write(registry, text).unwrap();

        let bindings = input.join(cs_profile::engine::controls::BINDINGS_FILE);
        let text = fs::read_to_string(&bindings).unwrap();
        fs::write(
            bindings,
            format!("{text}\n[[bind]]\naction='window:status'\nkeys=['KeyU']\n"),
        )
        .unwrap();

        let report = run_case(gpu, &input, &temp);
        let windows = report.steps.get(4).unwrap();
        assert_eq!(windows.passed, !ignores_escape, "{windows:#?}");
        let measured = &windows.measured;
        let attempts = measured["attempts"].as_array().unwrap();
        let attempt = |input: &str| attempts.iter().find(|row| row["input"] == input).unwrap();
        let status = attempt("btn_06");
        assert_eq!(status["window"], "status");
        assert_eq!(status["action"], "WindowOpen");
        assert_eq!(status["tab"], "status_page");
        assert_eq!(status["opened"], true);
        assert_eq!(
            status["closed_by"].as_str(),
            (!ignores_escape).then_some("Escape")
        );
        assert_eq!(attempt("btn_00")["opened"], true);
        assert_eq!(attempt("KeyU")["was_open"], false);
        assert_eq!(attempt("KeyU")["closed_by"], "same toggle");
        assert_eq!(
            measured["failures"],
            if ignores_escape {
                json!([{"window": "status", "input": "btn_06", "error": "window did not close by player input"}])
            } else {
                json!([])
            }
        );
        assert!(
            measured["window_rectangles"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["window"] == "status_page")
        );
    }
}

fn run_cases(gpu: &GpuDevice) {
    let baseline = tempfile::tempdir().unwrap();
    let input = baseline.path().join("data");
    smoke::generate(&input).unwrap();
    let controls = input.join(cs_profile::engine::controls::CONTROLS_FILE);
    let config = fs::read_to_string(&controls).unwrap();
    fs::write(controls, format!("{config}\n[controls]\nattack_facing_dot=0.7\n")).unwrap();
    let template = input.join("tables/npc_templates.toml");
    let row = fs::read_to_string(&template).unwrap();
    fs::write(template, format!("{row}\nbody_radius=8.0\n")).unwrap();
    let skill = input.join(smoke::SPEED_SKILL);
    let row = fs::read_to_string(&skill).unwrap();
    fs::write(skill, format!("{row}\ncooldown=0.511\n")).unwrap();
    let report = run_case(gpu, &input, &baseline);
    assert!(report.passed(), "{report:#?}");
    assert_eq!(report.steps.len(), 14);
    assert_eq!(
        report.steps.first().unwrap().measured.as_array().unwrap().len(),
        2
    );
    let attack = &report.steps.get(2).unwrap().measured;
    let default_point = check_goto(attack, 1.0);
    assert!(attack.get("prepared").and_then(|rows| rows.get(1)).is_none());
    assert_eq!(attack.get("target_reach_radius"), Some(&json!(8.0)));
    assert_eq!(attack.get("moving_after_strike"), Some(&json!(false)));
    let distance = attack
        .get("initial_distance_metres")
        .and_then(Value::as_f64)
        .unwrap();
    assert!(
        (distance - 10.0).abs() < 0.2,
        "distance to real spawn: {distance}"
    );

    let speed = &report.steps.get(3).unwrap().measured;
    let reuse = speed
        .get("confirmed_cooldown_seconds")
        .and_then(Value::as_f64)
        .unwrap();
    assert!((reuse - 0.511).abs() < 1e-6);
    assert_eq!(speed.get("learned"), Some(&json!(1)));
    assert_eq!(prepared(speed, 0).get("command"), Some(&json!("class 2")));
    assert_eq!(prepared(speed, 1).get("command"), Some(&json!("skillpoints 1")));
    let spend = prepared(speed, 2);
    assert_eq!(spend.get("command"), Some(&json!("SkillPointSpend page 3 +1")));
    assert_eq!(
        spend.get("reply"),
        Some(&json!("SkillPoints Spend, page 3: 1, free: 0"))
    );
    assert_eq!(speed["skill_confirmed"], json!(true));
    assert_eq!(speed["self_stats_move_speed"], json!(150));
    assert!(
        speed["cast_frames"]
            .as_array()
            .unwrap()
            .iter()
            .any(|frame| frame["casting"] == json!(true) && frame["metres"] == json!(0.0))
    );
    assert!(speed["held_after_buff_frames"].as_u64().unwrap() >= 10);
    assert!(
        speed["held_after_buff"]
            .as_array()
            .unwrap()
            .iter()
            .any(|frame| frame["rooted"] == true && frame["speed_factor"] == json!(1.5))
    );
    assert_eq!(speed["still_frames"], json!(0));
    assert!((speed["steady_mps"].as_f64().unwrap() - 4.5).abs() < 0.05);
    let run = speed["run_frames"].as_array().unwrap();
    assert_eq!(run.len(), 60);
    assert!(run.iter().all(|frame| frame["speed_factor"] == json!(1.5)));
    // The run first turns to a heading that no living hostile character blocks.
    let heading = &speed["run_heading"];
    assert!(heading["clear_heading"].is_number(), "{heading}");
    assert_eq!(heading["heading_reached"], json!(true), "{heading}");

    let windows = &report.steps.get(4).unwrap().measured;
    assert_eq!(windows.get("unresolved_required_controls"), Some(&json!([])));
    assert!(windows.get("item_icons_checked").and_then(Value::as_u64).unwrap() > 0);
    assert_eq!(
        windows.get("warnings"),
        Some(&json!([{
            "window": "world_map", "rect": [0, 0, 1024, 770], "axis": "y",
            "overflow_px": 2, "warning": "window layout exceeds viewport",
        }]))
    );
    let attempts = windows["attempts"].as_array().unwrap();
    let opening = |input: &str| {
        attempts
            .iter()
            .enumerate()
            .find(|(_, attempt)| attempt["input"] == input && attempt["opened"] == true)
            .unwrap()
    };
    let (map, map_attempt) = opening("btn_globalmap");
    for later in ["btn_00", "btn_minimap", "btn_hotkey", "btn_clan", "KeyN", "KeyM"] {
        assert!(map < opening(later).0, "{later}");
    }
    assert_eq!(map_attempt["closed_by"], json!("Escape"));
    assert_eq!(opening("btn_hotkey").1["closed_by"], json!("close control"));
    let (_, clan) = opening("btn_clan");
    // New characters have no clan. CSC-021 still gives them the plain clan tab.
    assert_eq!(clan["window"], json!("status"));
    assert_eq!(clan["tab"], json!("clan"));
    assert_eq!(clan["closed_by"], json!("Escape"));
    let (map_key_index, map_key) = opening("KeyM");
    assert!(opening("KeyN").0 < map_key_index);
    assert_eq!(map_key["press"], json!(1));
    assert_eq!(map_key["was_open"], json!(false));
    assert_eq!(map_key["closed_by"], json!("same toggle"));
    assert!(attempts.iter().all(|attempt| attempt.get("closed_by").is_some()));
    let skills: Vec<_> = attempts
        .iter()
        .filter(|attempt| attempt.get("window").and_then(Value::as_str) == Some("skills"))
        .cloned()
        .collect();
    assert_eq!(
        skills,
        json!([
            {"window": "skills", "input": "KeyK", "action": "window:skills", "press": 1, "was_open": false, "opened": true, "closed_by": "same toggle"},
        ]).as_array().unwrap().as_slice()
    );
    let skipped = windows.get("skipped").and_then(Value::as_array).unwrap();
    assert!(skipped.contains(&json!({
        "window": "familiar", "input": "KeyF", "action": "window:familiar", "press": 1,
        "was_open": false, "opened": false, "reason": "character has no summoned familiar",
    })));
    assert!(skipped.contains(&json!({
        "input": "btn_01", "action": "Exit", "reason": "not a window action",
    })));
    assert!(skipped.contains(&json!({
        "input": "Digit1", "action": "hotkey:1", "reason": "not a window action",
    })));

    let level_gated = tempfile::tempdir().unwrap();
    let input = level_gated.path().join("data");
    smoke::generate(&input).unwrap();
    let hud = input.join(cs_profile::engine::hud::FILE);
    let text = fs::read_to_string(&hud).unwrap();
    fs::write(hud, format!("{text}\n[coords]\nz_sign = -1\n")).unwrap();
    let skill = input.join(smoke::SPEED_SKILL);
    let text = fs::read_to_string(&skill).unwrap();
    fs::write(skill, text.replace("page=3\nrequired=1", "page=0\nrequired=2")).unwrap();
    let report = run_case(gpu, &input, &level_gated);
    assert!(report.passed(), "{report:#?}");
    let attack = &report.steps.get(2).unwrap().measured;
    assert_eq!(check_goto(attack, -1.0), default_point);
    let speed = &report.steps.get(3).unwrap().measured;
    let level = prepared(speed, 1);
    assert_eq!(level.get("command"), Some(&json!("level 2")));
    assert_eq!(level.get("ok"), Some(&json!(true)));
    let assignment = speed.get("hotkey_assignment").unwrap();
    // The quest popup shown over the skill slot takes the pointer only on its buttons and drag area (NQP-025,
    // Q-2460), so the skill window holds the slot by the mouse walk's own test (UIS-020, Q-2594) and no click is
    // needed to reach it.
    assert_eq!(assignment.get("ui_actions"), Some(&json!([])));
    assert_eq!(assignment.get("window_under_cursor"), Some(&json!("skills")));
    assert_eq!(
        assignment.get("hotkey_bar"),
        Some(&json!({"visible": true, "page": 1, "empty_slots": 1}))
    );

    let empty_spawn = tempfile::tempdir().unwrap();
    let input = empty_spawn.path().join("data");
    smoke::generate(&input).unwrap();
    // The spawn area stays empty because its war is declared but never opened.
    enable_profile_part(&input, "war");
    fs::write(
        input.join("profile/war.toml"),
        "[[war]]\nid=1\nname='war.smoke'\nzones=[1]\nkind='event'\n",
    )
    .unwrap();
    fs::write(
        input.join("strings/en/war.toml"),
        "'war.smoke'='Training Exercise'\n",
    )
    .unwrap();
    let zone = input.join(smoke::ZONE_FILE);
    let text = fs::read_to_string(&zone).unwrap();
    fs::write(zone, format!("{text}war=1\n")).unwrap();
    let report = run_case(gpu, &input, &empty_spawn);
    assert!(report.passed(), "{report:#?}");
    let attack = report.steps.get(2).unwrap();
    check_goto(&attack.measured, 1.0);
    assert!(attack.elapsed_seconds >= 20.0);
    assert!(
        attack
            .measured
            .get("prepared")
            .and_then(|rows| rows.get(2))
            .is_none()
    );
    assert_eq!(
        prepared(&attack.measured, 1),
        &json!({"command": "spawn 1", "ok": true, "reply": "spawned 1 of template 1"})
    );
    assert!(
        attack
            .measured
            .get("initial_distance_metres")
            .and_then(Value::as_f64)
            .unwrap()
            < 0.2
    );

    for (step, file, from, to) in [
        (
            2,
            smoke::BINDINGS,
            "[[binding]]\nkind=['player','monster']\naction=\"walk\"\nclips=[\"walk\"]\n",
            "",
        ),
        (3, smoke::STRIKE_RULE, "hp = 5", "hp = 0"),
        (4, smoke::SPEED_EFFECT, "percent=150", "percent=100"),
        (4, smoke::STATS, "\n[[row]]\nid=2\nkey='free_skill_points'", ""),
        (5, smoke::ICON_SETTINGS, "0.703125,0.703125", "1.0,1.0"),
        (
            5,
            "ui/smoke/skills.cslayout",
            "id = \"close\"",
            "id = \"unused_close\"",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let path = input.join(file);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "mutation does not match {}", path.display());
        fs::write(path, text.replacen(from, to, 1)).unwrap();
        if file == smoke::STRIKE_RULE {
            // Also exercise step 5 with empty inventory in a release that already fails combat.
            let creation = input.join(smoke::CREATION);
            let text = fs::read_to_string(&creation).unwrap();
            fs::write(creation, text.replace("right_hand=1001", "right_hand=0")).unwrap();
        }
        let report = run_case(gpu, &input, &temp);
        assert!(!report.passed(), "step {step} mutation escaped the smoke checks");
        let failed = report.steps.iter().find(|item| !item.passed).unwrap();
        assert_eq!(failed.step, step, "{report:#?}");
        if file == smoke::STRIKE_RULE {
            let windows = report.steps.get(4).unwrap();
            assert!(windows.passed, "{windows:#?}");
            assert_eq!(windows.measured.get("item_icons_checked"), Some(&json!(0)));
            assert_eq!(
                windows.measured.get("note"),
                Some(&json!("character has no items"))
            );
            assert!(
                failed
                    .measured
                    .get("prepared")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
            assert!(
                failed
                    .measured
                    .get("error")
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .contains("TST-041 damageability")
            );
        }
        if file == "ui/smoke/skills.cslayout" {
            assert_eq!(
                failed.measured.get("unresolved_required_controls"),
                Some(&json!([{"window": "skills", "path": "close"}]))
            );
        }
        if file == smoke::STATS {
            let command = prepared(&failed.measured, 1);
            assert_eq!(command.get("command"), Some(&json!("skillpoints 1")));
            assert_eq!(command.get("ok"), Some(&json!(false)));
            assert!(
                command
                    .get("reply")
                    .and_then(Value::as_str)
                    .unwrap()
                    .contains("free_skill_points")
            );
        }
        let frame = failed
            .frame
            .as_ref()
            .unwrap_or_else(|| panic!("step {step} missing failure frame: {report:#?}"));
        assert!(temp.path().join("report").join(frame).is_file());
    }
}

fn check_goto(attack: &Value, z_sign: f32) -> [f32; 2] {
    let area = attack.get("spawn_area").unwrap();
    assert_eq!(area.get("zone_file"), Some(&json!(smoke::ZONE_FILE)));
    assert_eq!(area.get("spawn_index"), Some(&json!(0)));
    assert_eq!(area.get("template"), Some(&json!(1)));
    assert_eq!(area.get("centre_xz"), Some(&json!([40.0, 78.0])));
    assert!(area.get("distance_metres").and_then(Value::as_f64).unwrap() > 40.0);
    let goto = prepared(attack, 0);
    let command: Vec<_> = goto
        .get("command")
        .and_then(Value::as_str)
        .unwrap()
        .split_whitespace()
        .collect();
    let ["goto", "1", x, z] = command.as_slice() else {
        panic!("unexpected goto command: {command:?}");
    };
    let x = x.parse::<f32>().unwrap();
    let z = z.parse::<f32>().unwrap() * z_sign;
    assert!(((x - 40.0).hypot(z - 78.0) - 10.0).abs() < 0.001);
    assert_eq!(goto.get("ok"), Some(&json!(true)));
    assert_eq!(goto.get("reply"), Some(&json!("teleported to zone 1")));
    [x, z]
}

fn prepared(measured: &Value, index: usize) -> &Value {
    measured.get("prepared").and_then(|rows| rows.get(index)).unwrap()
}

fn enable_profile_part(input: &Path, part: &str) {
    let manifest = input.join(cs_profile::MANIFEST_ID);
    let mut profile: toml::Table = fs::read_to_string(&manifest).unwrap().parse().unwrap();
    profile["parts"]["values"]
        .as_array_mut()
        .unwrap()
        .push(part.into());
    fs::write(manifest, toml::to_string(&profile).unwrap()).unwrap();
}

fn run_case(gpu: &GpuDevice, input: &Path, temp: &TempDir) -> cs_client::capture::SmokeReport {
    let release = build_release(input, &temp.path().join("store"));
    let report = run_smoke(&release, &temp.path().join("report"), gpu).unwrap();
    eprintln!(
        "{}",
        fs::read_to_string(temp.path().join("report/report.json")).unwrap()
    );
    report
}

fn build_release(input: &Path, store: &Path) -> PathBuf {
    let limits = Limits::default();
    let hash = cs_pack::build_folder(input, store, limits).unwrap();
    let version = semver::Version::new(1, 0, 0);
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: "synthetic".parse().unwrap(),
            channel: "live".parse().unwrap(),
            release: NonZeroU64::MIN,
        },
        time::OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: cs_testdata::PACKAGE_NAME.parse().unwrap(),
            version,
            manifest_hash: hash,
        }],
        ClientVersions {
            minimum: semver::Version::new(0, 1, 0),
            recommended: semver::Version::new(0, 1, 0),
        },
    )
    .unwrap();
    let path = store.join("channels/live.release");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, release.encode_zstd(&limits).unwrap()).unwrap();
    path
}
