//! T-ANI-06 through the viewer's REF-013/014 sequence and timing comparator.

#![allow(clippy::unwrap_used)]

use std::{collections::BTreeMap, fs, io::Read as _, path::Path, process::Command};

fn cases(root: &Path) -> BTreeMap<&'static str, Vec<String>> {
    let mut cases = BTreeMap::<_, Vec<_>>::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
                continue;
            }
            if entry.file_name() != "capture.toml" {
                continue;
            }
            let mut text = String::new();
            fs::File::open(entry.path())
                .unwrap()
                .take(1024 * 1024 + 1)
                .read_to_string(&mut text)
                .unwrap();
            assert!(text.len() <= 1024 * 1024, "capture.toml exceeds 1 MiB");
            let manifest = text.parse::<toml::Table>().unwrap();
            let Some(id) = manifest.get("id").and_then(toml::Value::as_str) else {
                continue;
            };
            let kind = manifest.get("kind").and_then(toml::Value::as_str);
            let playable = (kind == Some("sequence")
                && (manifest.contains_key("sequence") || manifest.contains_key("frames")))
                || (kind == Some("timing")
                    && manifest
                        .get("timing")
                        .and_then(|timing| timing.get("columns"))
                        .and_then(toml::Value::as_array)
                        .is_some_and(|columns| {
                            columns.iter().map(toml::Value::as_str).eq([
                                "t",
                                "event",
                                "frame_before",
                                "frame_after",
                            ]
                            .into_iter()
                            .map(Some))
                        }));
            if !playable {
                continue;
            }
            let objects = manifest
                .get("scene")
                .and_then(|scene| scene.get("objects"))
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten();
            for object in objects.filter(|object| object.get("clip").is_some()) {
                let action = object.get("action").and_then(toml::Value::as_str);
                for part in action
                    .into_iter()
                    .chain([id])
                    .flat_map(|value| value.split(|c: char| !c.is_ascii_alphabetic()))
                {
                    let name = match part {
                        "walk" => "walk",
                        "attack" => "attack",
                        "death" | "die" => "death",
                        _ => continue,
                    };
                    cases.entry(name).or_default().push(id.to_owned());
                }
            }
        }
    }
    cases
}

#[test]
#[ignore = "SKIPPED: requires reference anim/ captures, a full content store, and a developer cs-viewer"]
fn t_ani_06_reference_animation_timing() {
    let Some(root) = std::env::var_os("CS_REFERENCE_DIR") else {
        eprintln!("SKIPPED T-ANI-06: reference root is unset");
        return;
    };
    let anim = Path::new(&root).join("anim");
    if !anim.is_dir() {
        eprintln!("SKIPPED T-ANI-06: reference root has no anim/ captures");
        return;
    }
    let cases = cases(&anim);
    let missing: Vec<_> = ["walk", "attack", "death"]
        .into_iter()
        .filter(|name| !cases.contains_key(name))
        .collect();
    if !missing.is_empty() {
        eprintln!(
            "SKIPPED T-ANI-06: anim/ lacks {missing:?} captures with a scene object's clip and timed PNG frames or timing CSV (t,event,frame_before,frame_after)"
        );
        return;
    }
    let Some(store) = std::env::var_os("CS_CAPTURE_STORE") else {
        eprintln!("SKIPPED T-ANI-06: CS_CAPTURE_STORE must point to a full content package store");
        return;
    };
    let viewer = std::env::var_os("CS_ANI_VIEWER").unwrap_or_else(|| "cs-viewer".into());
    let report = tempfile::tempdir().unwrap();
    let output = Command::new(viewer)
        .arg(store)
        .args(["--unsigned", "--run-captures"])
        .arg(anim)
        .arg("--report")
        .arg(report.path())
        .output();
    let output = match output {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "SKIPPED T-ANI-06: build a developer cs-viewer and set CS_ANI_VIEWER to its executable"
            );
            return;
        }
        other => other.unwrap(),
    };
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(report.path().join("report.json")).unwrap()).unwrap();
    for (name, ids) in cases {
        assert!(
            report["captures"].as_array().unwrap().iter().any(|entry| {
                entry["status"] == "pass"
                    && entry["id"]
                        .as_str()
                        .is_some_and(|id| ids.iter().any(|case| case == id))
            }),
            "no {name} capture was compared successfully: {report}"
        );
    }
}

#[test]
fn t_ani_06_discovers_ref_014_sequence_and_timing_manifests() {
    let root = tempfile::tempdir().unwrap();
    for (folder, manifest) in [
        (
            "character-walk",
            r#"
id = "anim/character-walk"
kind = "sequence"
[sequence]
rate = 20
start = 0
count = 2
files = "frame-%02d.png"
[[scene.objects]]
asset = "characters/fixture.cschr"
clip = 1
frame = 0
"#,
        ),
        (
            "character-die",
            r#"
id = "anim/character-fall"
kind = "timing"
[timing]
start = "clip start"
tolerance = 0.05
file = "events.csv"
columns = ["t", "event", "frame_before", "frame_after"]
[[scene.objects]]
asset = "characters/fixture.cschr"
clip = 2
action = "die"
frame = 7
"#,
        ),
    ] {
        let folder = root.path().join(folder);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("capture.toml"), manifest).unwrap();
    }
    let discovered = cases(root.path());
    assert_eq!(discovered.get("walk").unwrap(), &["anim/character-walk"]);
    assert_eq!(discovered.get("death").unwrap(), &["anim/character-fall"]);
    assert!(!discovered.contains_key("attack"));
}
