#![allow(clippy::unwrap_used)]

use cs_profile::engine::effects::{self, DEFAULT_TRANSPARENT_MAX, TRANSPARENT_MAX};
use cs_profile::{MemorySource, Profile, ProfileValue, engine};

fn load(effect: &str, render: &str, camera: &str) -> Result<Profile, cs_profile::LoadError> {
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = 'effects-test'
version = '1.0.0'
profile_api = '1.0'
[parts]
values = ['effects', 'render', 'camera']",
        )
        .with("profile/effects.toml", effect)
        .with("profile/render.toml", render)
        .with("profile/camera.toml", camera);
    Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
}

#[test]
fn fxr_121_profile_defaults_and_event_bindings() {
    let defaults = load("", "", "").unwrap();
    effects::validate_profile(&defaults).unwrap();
    assert_eq!(
        defaults.int(TRANSPARENT_MAX),
        Some(i64::from(DEFAULT_TRANSPARENT_MAX))
    );
    assert_eq!(defaults.list("effects.events.hit.ids"), Some([].as_slice()));
    assert_eq!(defaults.float("projectile.local_range"), Some(40.0));
    for invalid in [63, 1_048_577] {
        assert!(load("", &format!("transparent_max = {invalid}"), "").is_err());
    }

    let events = "[events.hit]
ids = [10, 11]
choice = 'random'";
    let profile = load(events, "transparent_max = 1234", "").unwrap();
    assert_eq!(profile.str("effects.events.hit.choice"), Some("random"));
    assert_eq!(
        profile.list("effects.events.hit.ids"),
        Some([ProfileValue::Int(10), ProfileValue::Int(11)].as_slice())
    );
    assert_eq!(profile.int(TRANSPARENT_MAX), Some(1234));

    let too_many = format!(
        "[events.hit]
ids = [{}]",
        "1,".repeat(17)
    );
    assert!(load(&too_many, "", "").is_err());
    assert!(
        load(
            "[events.hit]
choice = 'unknown'",
            "",
            ""
        )
        .is_err()
    );
}

#[test]
fn fxr_121_joint_and_strike_settings_have_typed_defaults_and_bounds() {
    let profile = load("", "", "").unwrap();
    assert_eq!(profile.int("effects.target_source_joint"), Some(-1));
    assert_eq!(profile.get("effects.homing_joint"), Some(&ProfileValue::Unset));
    assert_eq!(profile.str("effects.strike_point"), Some("centre"));
    assert_eq!(profile.int("effects.events.quest_ready.joint"), Some(-1));
    let profile = load("target_source_joint=255\nhoming_joint=0\nstrike_point='weapon'\n[events.quest_ready]\njoint='highest'", "", "").unwrap();
    assert_eq!(profile.int("effects.target_source_joint"), Some(255));
    assert_eq!(profile.int("effects.homing_joint"), Some(0));
    assert_eq!(profile.str("effects.strike_point"), Some("weapon"));
    assert_eq!(profile.str("effects.events.quest_ready.joint"), Some("highest"));
    for bad in [
        "target_source_joint=-2",
        "homing_joint=256",
        "strike_point='tip'",
        "[events.quest_ready]\njoint=32768",
    ] {
        assert!(load(bad, "", "").is_err());
    }
}

#[test]
fn fxr_072_shared_pass_requires_effects_before_transparent() {
    let shared = "shared_transparent_pass = true";
    let invalid = load(shared, "", "").unwrap();
    let error = effects::validate_profile(&invalid).unwrap_err();
    assert!(error.contains("profile/render.toml"));
    assert!(error.contains("render.pass_order"));
    assert!(error.contains("effects.shared_transparent_pass"));

    let ordered = "pass_order = ['opaque','water','effects','transparent','weather']";
    effects::validate_profile(&load(shared, ordered, "").unwrap()).unwrap();
    effects::validate_profile(&load("", "", "").unwrap()).unwrap();
}

#[test]
fn fxr_121_profile_cross_checks_thinning_and_shake_bands() {
    let inverted = load(
        "thin_near = 30
thin_far = 10",
        "",
        "",
    )
    .unwrap();
    assert!(
        effects::validate_profile(&inverted)
            .unwrap_err()
            .contains(effects::THIN_NEAR)
    );
    for camera in [
        "[shake]
bands = [1, 0.5]",
        "[shake]
bands = [0.5, 0.5]",
        "[shake]
end = 0.6",
        "[shake]
rates = [1, 2]",
    ] {
        assert!(effects::validate_profile(&load("", "", camera).unwrap()).is_err());
    }
    let no_bands = load(
        "",
        "",
        "[shake]
bands = []
rates = [1]",
    )
    .unwrap();
    effects::validate_profile(&no_bands).unwrap();
}

#[test]
fn fxr_121_motion_bindings_are_bounded_and_typed() {
    assert_eq!(
        load("", "", "").unwrap().get(effects::MOTION),
        Some(&ProfileValue::Record(Default::default()))
    );
    let bindings = r#"motion = { "1" = 'straight', "2" = 'homing', "3" = 'fixed', "4294967295" = 'sweep' }"#;
    assert!(load(bindings, "", "").is_ok());
    for value in ["'arc'", "'float'", "'invalid'", "1"] {
        assert!(load(&format!("motion = {{ '7' = {value} }}"), "", "").is_err());
    }
    for id in ["effect", "-1", "4294967296"] {
        assert!(load(&format!("motion = {{ '{id}' = 'fixed' }}"), "", "").is_err());
    }
    let entries = (1..=256)
        .map(|id| format!(r#""{id}"='fixed'"#))
        .collect::<Vec<_>>()
        .join(",");
    assert!(load(&format!("motion = {{ {entries} }}"), "", "").is_ok());
    assert!(load(&format!("motion = {{ {entries}, '257'='fixed' }}"), "", "").is_err());
    assert!(load("motion = { '7' =", "", "").is_err());
    assert!(load(&" ".repeat(cs_profile::MAX_FILE_BYTES + 1), "", "").is_err());
}

#[test]
fn fxr_098_q_1714_profile_event_binds_with_engine_fields_and_defaults() {
    let profile = load(
        "events.lantern.ids = [5]
[events.parade]
ids = [901, 902]
choice = 'nation'
joint = 'highest'
[events.hit]
ids = [7]",
        "",
        "",
    )
    .unwrap();
    assert_eq!(
        profile.list("effects.events.parade.ids"),
        Some([ProfileValue::Int(901), ProfileValue::Int(902)].as_slice())
    );
    assert_eq!(profile.str("effects.events.parade.choice"), Some("nation"));
    assert_eq!(profile.str("effects.events.parade.joint"), Some("highest"));
    assert_eq!(
        profile.list("effects.events.lantern.ids"),
        Some([ProfileValue::Int(5)].as_slice())
    );
    assert_eq!(profile.str("effects.events.lantern.choice"), Some("first"));
    assert_eq!(profile.int("effects.events.lantern.joint"), Some(-1));
    assert_eq!(
        profile.origin("effects.events.lantern.joint"),
        Some(&cs_profile::Origin::Default)
    );
    assert_eq!(
        effects::profile_events(&profile).collect::<Vec<_>>(),
        ["lantern", "parade"]
    );
    assert_eq!(effects::profile_events(&load("", "", "").unwrap()).count(), 0);
}

#[test]
fn fxr_098_q_1714_profile_event_values_follow_engine_rules() {
    for bad in [
        format!("[events.parade]\nids = [{}]", "1,".repeat(17)),
        "[events.parade]\nids = [-1]".to_owned(),
        "[events.parade]\nids = [4294967296]".to_owned(),
        "[events.parade]\nchoice = 'unknown'".to_owned(),
        "[events.parade]\njoint = 32768".to_owned(),
        "[events.parade]\njoint = 'lowest'".to_owned(),
        "[events.parade]\nsound = 1".to_owned(),
        "events.parade = [1]".to_owned(),
    ] {
        assert!(load(&bad, "", "").is_err(), "{bad}");
    }
    let edge = load(
        &format!(
            "[events.parade]\nids = [0, {}]\njoint = -32768\nchoice = 'random'",
            u32::MAX
        ),
        "",
        "",
    )
    .unwrap();
    assert_eq!(edge.int("effects.events.parade.joint"), Some(-32768));
    assert_eq!(edge.str("effects.events.parade.choice"), Some("random"));
}

#[test]
fn fxr_098_q_1714_profile_event_names_are_lowercase_and_not_engine_events() {
    for name in ["parade", "a", "lantern_2", &"x".repeat(64)] {
        assert!(effects::is_profile_event_name(name), "{name}");
    }
    for name in effects::EVENTS {
        assert!(!effects::is_profile_event_name(name), "{name}");
    }
    for name in [
        "",
        "Parade",
        "PARADE",
        "2nd",
        "_parade",
        "bad-name",
        "a.b",
        &"x".repeat(65),
    ] {
        assert!(!effects::is_profile_event_name(name), "{name}");
    }
    for bad in [
        "[events.Parade]\nids = [1]",
        "[events.bad-name]\nids = [1]",
        "[events.2nd]\nids = [1]",
    ] {
        assert!(load(bad, "", "").is_err(), "{bad}");
    }
    // An engine event's name keeps its fixed entries and is not a profile event.
    let engine = load("[events.hit]\nids = [7]", "", "").unwrap();
    assert_eq!(effects::profile_events(&engine).count(), 0);
    assert!(load("[events.hit]\nsound = 1", "", "").is_err());
}
