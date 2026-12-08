//! HLS-040 server helper declarations and validation.

#![allow(clippy::panic, clippy::unwrap_used)]

use cs_profile::{
    LoadError, MANIFEST_ID, MAX_FILE_BYTES, MemorySource, Origin, ProblemKind, Profile, ProfileValue,
    engine::{self, helper_server::FILE},
};

const VALUES: &str = include_str!("fixtures/complete-profile/profile/world/helper.toml");

fn load(group: &str, file: &str, values: &str) -> Result<Profile, LoadError> {
    let mut source = MemorySource::new().with(
        MANIFEST_ID,
        format!("name='test'\nversion='1.0.0'\nprofile_api='1.20'\n[parts]\nvalues={group}"),
    );
    if !file.is_empty() {
        source.insert(file, values);
    }
    Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
}

fn load_helper(values: &str) -> Result<Profile, LoadError> {
    load("['helper_world']", FILE, values)
}

#[test]
fn accepts_server_helper_values() {
    let profile = load_helper(VALUES).unwrap();
    for (key, value) in [
        ("town.enabled", false.into()),
        ("town.cooldown", 3600.0.into()),
        ("town.server_checks", false.into()),
        ("town.refuse_zones", ProfileValue::List(vec![2.into(), 3.into()])),
        ("town.hp_exempt_zones", ProfileValue::List(vec![4.into()])),
        ("town.min_hp_percent", 100.into()),
        (
            "town.sources",
            ProfileValue::List(vec!["saved_bind".into(), "bind".into(), "start".into()]),
        ),
        ("recommend.cooldown", 86400.0.into()),
    ] {
        assert_eq!(profile.get(key), Some(&value), "{key}");
        assert_eq!(profile.origin(key), Some(&Origin::File(FILE.into())), "{key}");
    }
    let points = profile.list("town.points").unwrap();
    let [ProfileValue::Record(first), ProfileValue::Record(second)] = points else {
        panic!("expected two town point records");
    };
    assert_eq!(first.get("to_zone"), Some(&3.into()));
    assert_eq!(first.get("heading"), Some(&0.5.into()));
    assert!(
        second
            .get("to_zone")
            .is_none_or(|value| *value == ProfileValue::Unset)
    );
    assert!(
        second
            .get("heading")
            .is_none_or(|value| *value == ProfileValue::Unset)
    );
    assert_eq!(profile.origin("town.points"), Some(&Origin::File(FILE.into())));
}

#[test]
fn omitting_helper_file_uses_defaults() {
    let profile = load("[]", "", "").unwrap();
    for (key, value) in [
        ("town.enabled", true.into()),
        ("town.cooldown", 0.0.into()),
        ("town.server_checks", true.into()),
        ("town.refuse_zones", ProfileValue::List(vec![])),
        ("town.hp_exempt_zones", ProfileValue::List(vec![])),
        ("town.min_hp_percent", 0.into()),
        ("town.points", ProfileValue::List(vec![])),
        (
            "town.sources",
            ProfileValue::List(vec!["table".into(), "start".into()]),
        ),
        ("recommend.cooldown", 10.0.into()),
    ] {
        assert_eq!(profile.get(key), Some(&value), "{key}");
        assert_eq!(profile.origin(key), Some(&Origin::Default), "{key}");
    }
}

#[test]
fn refuses_invalid_helper_values() {
    let zones = ["1"; 17].join(",");
    let point = "{zone=1,nation=0,area=[1,2,3,4],whole_metres=false}";
    let points = [point; 257].join(",");
    for (key, values) in [
        ("cooldown", "[town]\ncooldown=-0.1".into()),
        ("cooldown", "[town]\ncooldown=3600.1".into()),
        ("cooldown", "[recommend]\ncooldown=86400.1".into()),
        ("min_hp_percent", "[town]\nmin_hp_percent=101".into()),
        ("refuse_zones", format!("[town]\nrefuse_zones=[{zones}]")),
        ("hp_exempt_zones", "[town]\nhp_exempt_zones=[65536]".into()),
        ("sources", "[town]\nsources=['unknown']".into()),
        (
            "sources",
            "[town]\nsources=['table','bind','start','saved_bind','table']".into(),
        ),
        ("points", format!("[town]\npoints=[{points}]")),
        (
            "points",
            format!("[town]\npoints=[{}]", point.replace("zone=1", "zone=0")),
        ),
        (
            "points",
            format!("[town]\npoints=[{}]", point.replace("nation=0", "nation=256")),
        ),
        (
            "points",
            format!("[town]\npoints=[{}]", point.replace("1,2,3,4", "1,2,3")),
        ),
        (
            "points",
            format!("[town]\npoints=[{}]", point.replace("1,2,3,4", "1,2,3,1e39")),
        ),
    ] {
        let error = load_helper(&values).unwrap_err();
        assert!(
            error.problems.iter().any(|p| {
                p.file == FILE
                    && p.key.as_deref().is_some_and(|name| name.ends_with(key))
                    && matches!(p.kind, ProblemKind::Value(_))
            }),
            "{error}"
        );
    }
}

#[test]
fn refuses_helper_keys_in_other_files() {
    for (group, file, values) in [
        ("town", "profile/town.toml", "enabled=false"),
        ("recommend", "profile/recommend.toml", "cooldown=20"),
        ("world", "profile/world.toml", VALUES),
        ("helper_world", "profile/helper_world.toml", VALUES),
    ] {
        let error = load(&format!("[{group:?}]"), file, values).unwrap_err();
        assert!(error.problems.iter().any(|p| p.file == file), "{error}");
    }
}

#[test]
fn refuses_oversized_and_truncated_helper_files() {
    for (values, expected) in [
        (" ".repeat(MAX_FILE_BYTES + 1), "the limit is"),
        ("[town]\npoints=[{zone=1".into(), "TOML"),
    ] {
        let error = load_helper(&values).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|p| p.file == FILE && p.kind.to_string().contains(expected)),
            "{error}"
        );
    }
}
