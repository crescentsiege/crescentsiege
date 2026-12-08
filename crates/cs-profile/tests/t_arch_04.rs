//! T-ARCH-04, loader half (ARCH-040, ARCH-041, ARCH-043): profiles with an unknown key, a wrong type, an
//! out-of-range value and a wrong API version each fail with a message naming the file and key; an empty
//! profile loads with every value at its default. (Starting a headless session that reaches the world is
//! deferred to M5, spec#5.)

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::time::Duration;

use common::*;
use cs_profile::{
    ApiVersionError, EngineTables, MemorySource, Origin, PROFILE_API, ProblemKind, Profile, ProfileValue,
};

/// Asserts the message names the file and the key.
fn assert_names(msg: &str, file: &str, key: &str) {
    assert!(msg.contains(file), "message does not name file `{file}`: {msg}");
    assert!(
        msg.contains(&format!("key `{key}`")),
        "message does not name key `{key}`: {msg}"
    );
}

#[test]
fn t_arch_04_empty_profile_loads_with_defaults() {
    let schema = test_schema();
    let src = MemorySource::new().with(
        "profile/profile.toml",
        manifest(&PROFILE_API.to_string(), &[], &[]),
    );
    let p = Profile::load(&src, &schema, &EngineTables::new()).unwrap();
    assert_eq!(p.values().count(), schema.len());
    for e in schema.entries() {
        assert_eq!(p.get(&e.name), Some(&e.default), "{}", e.name);
        assert_eq!(p.origin(&e.name), Some(&Origin::Default));
    }
    let m = p.manifest().unwrap();
    assert_eq!(m.name, "test-profile");
    assert_eq!(m.profile_api, PROFILE_API);
    assert!(p.tables().is_empty());

    // The manifest without a [parts] table is just as empty.
    let src = MemorySource::new().with(
        "profile/profile.toml",
        "name = \"bare\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n",
    );
    let p = Profile::load(&src, &schema, &EngineTables::new()).unwrap();
    for e in schema.entries() {
        assert_eq!(p.get(&e.name), Some(&e.default));
    }

    // Profile::defaults gives the same values without any files.
    let d = Profile::defaults(&schema, &EngineTables::new());
    assert!(d.manifest().is_none());
    assert_eq!(d.values().collect::<Vec<_>>(), p.values().collect::<Vec<_>>());
}

#[test]
fn t_arch_04_profile_values_override_defaults() {
    let src = profile_with(&[
        (
            "movement",
            "walk_speed = 5\nturn_rate = 90\n[jump]\nheight = 2.5\n",
        ),
        ("camera", "mode = \"fixed\"\nshake = false\n"),
        (
            "ui",
            "title = \"Neutral\"\nlayout.inventory = \"ui/other.layout\"\n",
        ),
        ("timing", "respawn = \"1.5s\"\nlevels = [1, 2, 3]\n"),
    ]);
    let p = load(&src).unwrap();
    assert_eq!(p.float("movement.walk_speed"), Some(5.0));
    assert_eq!(p.int("movement.turn_rate"), Some(90));
    assert_eq!(p.float("movement.jump.height"), Some(2.5));
    assert_eq!(p.str("camera.mode"), Some("fixed"));
    assert_eq!(p.bool("camera.shake"), Some(false));
    assert_eq!(p.str("ui.title"), Some("Neutral"));
    assert_eq!(p.str("ui.layout.inventory"), Some("ui/other.layout"));
    assert_eq!(p.duration("timing.respawn"), Some(Duration::from_millis(1500)));
    assert_eq!(
        p.list("timing.levels"),
        Some(&[ProfileValue::Int(1), ProfileValue::Int(2), ProfileValue::Int(3)][..])
    );
    assert_eq!(
        p.origin("movement.jump.height"),
        Some(&Origin::File("profile/movement.toml".to_owned()))
    );
    // Accessors of the wrong type and unknown names give nothing.
    assert_eq!(p.int("movement.walk_speed"), None);
    assert_eq!(p.get("movement.nothing"), None);

    // A partial file leaves the other entries of its group at their defaults.
    let p = load(&profile_with(&[("movement", "turn_rate = 1\n")])).unwrap();
    assert_eq!(p.float("movement.walk_speed"), Some(4.0));
    assert_eq!(p.origin("movement.walk_speed"), Some(&Origin::Default));
}

#[test]
fn t_arch_04_unknown_key_names_file_and_key() {
    let msg = load_err(&profile_with(&[("movement", "walk_sped = 1.0\n")]));
    assert_names(&msg, "profile/movement.toml", "walk_sped");
    assert!(msg.contains("unknown key"), "{msg}");

    // Nested, written as a table and as a dotted key.
    let msg = load_err(&profile_with(&[("movement", "[jump]\nhieght = 1.0\n")]));
    assert_names(&msg, "profile/movement.toml", "jump.hieght");
    let msg = load_err(&profile_with(&[("movement", "jump.hieght = 1.0\n")]));
    assert_names(&msg, "profile/movement.toml", "jump.hieght");

    // A quoted key containing a dot does not reach a nested entry.
    let msg = load_err(&profile_with(&[("movement", "\"jump.height\" = 1.0\n")]));
    assert_names(&msg, "profile/movement.toml", "jump.height");

    // Unknown keys in the manifest.
    let src = MemorySource::new().with(
        "profile/profile.toml",
        format!(
            "{}colour = \"red\"\n",
            manifest("1.0", &[], &[]).replace("[parts]\n", "")
        ),
    );
    assert_names(&load_err(&src), "profile/profile.toml", "colour");
    let src = MemorySource::new().with(
        "profile/profile.toml",
        format!("{}scripts = []\n", manifest("1.0", &[], &[])),
    );
    assert_names(&load_err(&src), "profile/profile.toml", "parts.scripts");
}

#[test]
fn t_arch_04_wrong_type_names_file_and_key() {
    let cases: &[(&str, &str, &str)] = &[
        ("movement", "walk_speed = \"fast\"\n", "walk_speed"),
        ("movement", "turn_rate = 1.5\n", "turn_rate"),
        ("movement", "jump = 3\n", "jump"),
        ("movement", "[jump.height]\nx = 1\n", "jump.height"),
        ("camera", "shake = 1\n", "shake"),
        ("camera", "mode = 2\n", "mode"),
        ("ui", "title = [\"a\"]\n", "title"),
        ("timing", "respawn = 5\n", "respawn"),
        ("timing", "levels = 10\n", "levels"),
        ("timing", "levels = [1, \"2\"]\n", "levels"),
        ("timing", "respawn = 1979-05-27\n", "respawn"),
    ];
    for (group, text, key) in cases {
        let msg = load_err(&profile_with(&[(group, text)]));
        assert_names(&msg, &format!("profile/{group}.toml"), key);
        assert!(msg.contains("wrong type"), "{msg}");
    }
    // In the manifest.
    let src = MemorySource::new().with(
        "profile/profile.toml",
        "name = \"x\"\nversion = \"1.0.0\"\nprofile_api = 1\n",
    );
    let msg = load_err(&src);
    assert_names(&msg, "profile/profile.toml", "profile_api");
    assert!(msg.contains("wrong type"), "{msg}");
}

#[test]
fn t_arch_04_out_of_range_names_file_and_key() {
    let cases: &[(&str, &str, &str, &str)] = &[
        ("movement", "walk_speed = 100.5\n", "walk_speed", "out of range"),
        ("movement", "walk_speed = -1\n", "walk_speed", "out of range"),
        (
            "movement",
            "walk_speed = nan\n",
            "walk_speed",
            "not a finite number",
        ),
        ("movement", "turn_rate = 721\n", "turn_rate", "out of range"),
        (
            "movement",
            "jump.height = 10.000001\n",
            "jump.height",
            "out of range",
        ),
        ("camera", "mode = \"spinning\"\n", "mode", "is not one of"),
        (
            "ui",
            "title = \"123456789012345678901234567890123\"\n",
            "title",
            "at most 32",
        ),
        (
            "ui",
            "layout.inventory = \"UI/Bad\"\n",
            "layout.inventory",
            "not a valid asset ID",
        ),
        ("timing", "respawn = \"601s\"\n", "respawn", "out of range"),
        ("timing", "respawn = \"soon\"\n", "respawn", "not a duration"),
        ("timing", "levels = [1, 2, 3, 4, 5]\n", "levels", "must be 0 to 4"),
        ("timing", "levels = [1, 0]\n", "levels", "item 1"),
    ];
    for (group, text, key, what) in cases {
        let msg = load_err(&profile_with(&[(group, text)]));
        assert_names(&msg, &format!("profile/{group}.toml"), key);
        assert!(msg.contains(what), "expected `{what}` in: {msg}");
    }
}

#[test]
fn t_arch_04_wrong_api_version_names_file_and_key() {
    let schema = test_schema();
    let run = |api: &str| {
        let src = MemorySource::new().with("profile/profile.toml", manifest(api, &[], &[]));
        Profile::load(&src, &schema, &EngineTables::new()).unwrap_err()
    };
    // Wrong major (newer and older).
    for api in ["2.0", "0.9"] {
        let e = run(api);
        let msg = e.to_string();
        assert_names(&msg, "profile/profile.toml", "profile_api");
        assert!(msg.contains(&format!("profile API {api}")), "{msg}");
        assert!(msg.contains(&PROFILE_API.to_string()), "{msg}");
        assert!(matches!(
            e.problems[0].kind,
            ProblemKind::ApiVersion(ApiVersionError::WrongMajor { .. })
        ));
        assert_eq!(e.problems.len(), 1);
    }
    // Same major, newer minor.
    let newer = format!("{}.{}", PROFILE_API.major, PROFILE_API.minor + 1);
    let e = run(&newer);
    let msg = e.to_string();
    assert_names(&msg, "profile/profile.toml", "profile_api");
    assert!(
        msg.contains(&newer) && msg.contains(&PROFILE_API.to_string()),
        "{msg}"
    );
    assert!(matches!(
        e.problems[0].kind,
        ProblemKind::ApiVersion(ApiVersionError::NewerMinor { .. })
    ));
    // Not a version at all.
    let msg = run("one").to_string();
    assert_names(&msg, "profile/profile.toml", "profile_api");

    // A wrong version stops loading before any value file is read: its keys may follow another API.
    let mut src = profile_with(&[("movement", "something_new = 1\n")]);
    src.insert("profile/profile.toml", manifest("2.0", &["movement"], &[]));
    let e = Profile::load(&src, &schema, &EngineTables::new()).unwrap_err();
    assert_eq!(e.problems.len(), 1, "{e}");
}

#[test]
fn manifest_problems_name_file_and_key() {
    let cases: &[(&str, &str)] = &[
        ("version = \"1.0.0\"\nprofile_api = \"1.0\"\n", "name"),
        ("name = \"x\"\nprofile_api = \"1.0\"\n", "version"),
        ("name = \"x\"\nversion = \"1.0.0\"\n", "profile_api"),
        (
            "name = \"Bad Name\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n",
            "name",
        ),
        (
            "name = \"x\"\nversion = \"1.0\"\nprofile_api = \"1.0\"\n",
            "version",
        ),
        (
            "name = \"x\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\nparts = 1\n",
            "parts",
        ),
        (
            "name = \"x\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n[parts]\nvalues = [\"a\", \"a\"]\n",
            "parts.values",
        ),
        (
            "name = \"x\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n[parts]\nvalues = [\"profile\"]\n",
            "parts.values",
        ),
        (
            "name = \"x\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n[parts]\ntables = [\"Bad\"]\n",
            "parts.tables",
        ),
        (
            "name = \"x\"\nversion = \"1.0.0\"\nprofile_api = \"1.0\"\n[parts]\nrules = [1]\n",
            "parts.rules",
        ),
    ];
    for (text, key) in cases {
        let msg = load_err(&MemorySource::new().with("profile/profile.toml", *text));
        assert_names(&msg, "profile/profile.toml", key);
    }
    let msg = load_err(&MemorySource::new().with("profile/profile.toml", "name = "));
    assert!(
        msg.contains("profile/profile.toml") && msg.contains("invalid TOML"),
        "{msg}"
    );
    let msg = load_err(&MemorySource::new());
    assert!(
        msg.contains("profile/profile.toml") && msg.contains("missing file"),
        "{msg}"
    );

    // Rules are reserved: the field is accepted and listed, scripts are not read.
    let src = MemorySource::new()
        .with(
            "profile/profile.toml",
            format!("{}rules = [\"damage\"]\n", manifest("1.0", &[], &[])),
        )
        .with("profile/rules/damage.luau", "not read");
    let p = load(&src).unwrap();
    assert_eq!(p.manifest().unwrap().parts.rules, ["damage"]);
}

#[test]
fn file_layout_is_checked() {
    // A value file the manifest does not declare.
    let mut src = profile_with(&[]);
    src.insert("profile/movement.toml", "turn_rate = 1\n");
    let msg = load_err(&src);
    assert!(
        msg.contains("profile/movement.toml") && msg.contains("parts.values"),
        "{msg}"
    );

    // A declared value file that is missing.
    let mut src = profile_with(&[("movement", "")]);
    src.remove("profile/movement.toml");
    let msg = load_err(&src);
    assert_names(&msg, "profile/profile.toml", "parts.values");
    assert!(msg.contains("profile/movement.toml"), "{msg}");

    // A value file for a group the engine does not define.
    let msg = load_err(&profile_with(&[("weather", "rain = true\n")]));
    assert!(
        msg.contains("profile/weather.toml") && msg.contains("no profile entries"),
        "{msg}"
    );

    // Stray files.
    for stray in [
        "profile/notes.txt",
        "profile/movement/x.toml",
        "profile/tables/x.csv",
    ] {
        let mut src = profile_with(&[]);
        src.insert(stray, "x");
        let msg = load_err(&src);
        assert!(msg.contains(stray) && msg.contains("unexpected file"), "{msg}");
    }

    // Bad UTF-8 and bad TOML in a value file name the file.
    let mut src = profile_with(&[("movement", "")]);
    src.insert("profile/movement.toml", vec![0xff, 0xfe]);
    assert!(load_err(&src).contains("profile/movement.toml: invalid TOML: not UTF-8"));
    let msg = load_err(&profile_with(&[("movement", "walk_speed = = 1\n")]));
    assert!(msg.contains("profile/movement.toml: invalid TOML"), "{msg}");

    // Too large.
    let mut src = profile_with(&[("movement", "")]);
    src.insert(
        "profile/movement.toml",
        vec![b' '; cs_profile::MAX_FILE_BYTES + 1],
    );
    assert!(load_err(&src).contains("profile/movement.toml"));
}

#[test]
fn every_problem_is_reported() {
    let src = profile_with(&[
        ("movement", "walk_sped = 1.0\nturn_rate = 9999\n"),
        ("camera", "mode = 1\n"),
    ]);
    let e = load(&src).unwrap_err();
    assert_eq!(e.problems.len(), 3, "{e}");
    let msg = e.to_string();
    assert_names(&msg, "profile/movement.toml", "walk_sped");
    assert_names(&msg, "profile/movement.toml", "turn_rate");
    assert_names(&msg, "profile/camera.toml", "mode");
}
