#![allow(clippy::unwrap_used)]

use std::process::Command;

fn client() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cs-client"))
}

#[test]
fn t_set_01_schema_command_reports_every_definition() {
    use cs_profile::{Profile, engine, settings_schema};
    let defaults = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let schema = settings_schema::schema(&defaults);
    let output = client().args(["settings", "schema"]).output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), schema.len());
    for (line, (key, row)) in text.lines().zip(schema) {
        assert!(line.starts_with(&format!("{key}\t")));
        assert!(line.contains(&format!("type={:?}", row.ty)));
        assert!(line.contains(&format!("scope={:?}", row.scope)));
        assert!(line.contains(&format!("applies={:?}", row.applies)));
        assert!(line.contains("default="));
    }
}

#[test]
fn t_set_16_invalid_flag_exits_with_code_three() {
    for flag in [
        "video.no_such_option=true",
        "state.last_world_group=2",
        "video.vsync=no",
    ] {
        let root = tempfile::tempdir().unwrap();
        let output = client()
            .args(["--headless", "--setting", flag])
            .env("XDG_CONFIG_HOME", root.path())
            .env("XDG_STATE_HOME", root.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3), "{:?}", output);
        assert!(String::from_utf8_lossy(&output.stderr).contains("setting"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn t_set_16_dump_reports_file_flag_and_schema_without_storing_flags() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("crescentsiege/realm-test");
    let path = folder.join("settings.toml");
    fs::create_dir_all(folder).unwrap();
    let stored = "format = 1\nvideo.vsync = false\nvideo.frame_cap = 900\nfuture.flag = true\n";
    fs::write(&path, stored).unwrap();
    let dump = |args: &[&str]| {
        let output = client()
            .args(["settings", "dump", "--realm", "realm-test"])
            .args(args)
            .env("XDG_CONFIG_HOME", root.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(stderr.matches("unknown settings key preserved").count(), 1);
        assert_eq!(stderr.matches("setting clamped to the allowed range").count(), 1);
        String::from_utf8(output.stdout).unwrap()
    };
    let overridden = dump(&["--setting", "video.vsync=true"]);
    assert!(overridden.contains("video.vsync = true # flag"));
    assert!(overridden.contains("video.brightness = 1.0 # schema"));
    assert!(!overridden.contains("interface.names"));
    assert!(dump(&[]).contains("video.vsync = false # file"));
    assert_eq!(fs::read_to_string(path).unwrap(), stored);
}

#[cfg(all(feature = "dev", target_os = "linux"))]
#[test]
fn t_set_16_dump_reads_defaults_from_a_developer_profile() {
    use std::fs;
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("profile/ui")).unwrap();
    fs::write(
        root.path().join("profile/profile.toml"),
        "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'",
    )
    .unwrap();
    fs::write(
        root.path().join("profile/ui/settings.toml"),
        "[defaults]\nvideo.frame_cap = 60\n[locked]\nvideo.shadows = false",
    )
    .unwrap();
    let output = client()
        .args(["settings", "dump", "--content"])
        .arg(root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = String::from_utf8(output.stdout).unwrap();
    assert!(output.contains("video.frame_cap = 60 # profile"));
    assert!(output.contains("video.shadows = false # profile (locked)"));
}
