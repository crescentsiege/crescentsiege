//! T-TST-03 on generated releases, including monster preparation, skill preparation and playability failures.

#![cfg(all(feature = "dev", feature = "dev-plaintext"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::{
    fs,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use cs_client::capture::{run_smoke, run_smoke_without_item_spawns};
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

#[test]
fn tst_042_rule_fallback_fails_skill_step() {
    with_gpu(|gpu| {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("data");
        smoke::generate(&input).unwrap();
        let manifest = input.join(cs_profile::MANIFEST_ID);
        let mut profile: toml::Table = fs::read_to_string(&manifest).unwrap().parse().unwrap();
        // The client only installs scripted rules for profiles newer than API 1.0.
        profile["profile_api"] = "1.1".into();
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

fn assert_only_failed_step(report: &cs_client::capture::SmokeReport, step: usize) {
    assert!(!report.passed());
    assert!(report.session_error.is_none(), "{report:#?}");
    assert_eq!(report.steps.len(), 6);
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
    assert_eq!(report.steps.len(), 6);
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
            {"window": "skills", "input": "KeyK", "action": "window:skills", "press": 1, "was_open": true, "opened": false, "closed_by": "same toggle"},
            {"window": "skills", "input": "KeyK", "action": "window:skills", "press": 2, "was_open": false, "opened": true, "closed_by": "same toggle"},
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
    assert_eq!(
        assignment
            .get("ui_actions")
            .and_then(|clicks| clicks.get(0))
            .and_then(|click| click.get("covering_window")),
        Some(&json!("quest_popup"))
    );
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
