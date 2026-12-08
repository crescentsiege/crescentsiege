//! Shared helpers: a test profile schema with every value type, and in-memory profiles.
#![allow(dead_code)]

use std::time::Duration;

use cs_profile::{
    EngineTables, Entry, LoadError, MemorySource, Profile, ProfileSchema, ProfileValue, ValueType,
};

/// A schema with one entry of every value type, nested groups, and every entry kind. Test data only: the
/// engine itself registers no entries yet.
pub fn test_schema() -> ProfileSchema {
    let mut s = ProfileSchema::new();
    let entries = [
        Entry::constant(
            "movement.walk_speed",
            ValueType::float(0.0, 100.0),
            4.0,
            "Walking speed in metres per second.",
        ),
        Entry::constant(
            "movement.turn_rate",
            ValueType::int(0, 720),
            180,
            "Turn rate in degrees per second.",
        ),
        Entry::constant(
            "movement.jump.height",
            ValueType::float(0.0, 10.0),
            1.0,
            "Jump height in metres.",
        ),
        Entry::switch(
            "camera.mode",
            ValueType::enumeration(&["orbit", "fixed", "first_person"]),
            "orbit",
            "Camera behaviour.",
        ),
        Entry::switch(
            "camera.shake",
            ValueType::Bool,
            true,
            "Whether hits shake the camera.",
        ),
        Entry::constant("ui.title", ValueType::string(32), "Game", "Window title."),
        Entry::binding(
            "ui.layout.inventory",
            ValueType::asset_id(),
            "ui/layouts/inventory.layout",
            "Layout of the inventory window.",
        ),
        Entry::constant(
            "timing.respawn",
            ValueType::duration(Duration::ZERO, Duration::from_secs(600)),
            Duration::from_secs(5),
            "Delay before respawning.",
        ),
        Entry::constant(
            "timing.levels",
            ValueType::list(ValueType::int(1, 1000), 0, 4),
            vec![10, 20],
            "Experience needed per level.",
        ),
    ];
    for e in entries {
        s.register(e).unwrap();
    }
    s
}

/// A valid manifest declaring the given value files and table schema files.
pub fn manifest(api: &str, values: &[&str], tables: &[&str]) -> String {
    let list = |items: &[&str]| {
        items
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "name = \"test-profile\"\nversion = \"0.1.0\"\nprofile_api = \"{api}\"\n\n[parts]\nvalues = [{}]\ntables = [{}]\n",
        list(values),
        list(tables)
    )
}

/// A profile with a manifest declaring `files` (`(group, contents)`) and those value files.
pub fn profile_with(files: &[(&str, &str)]) -> MemorySource {
    let groups: Vec<&str> = files.iter().map(|(g, _)| *g).collect();
    let mut src = MemorySource::new().with("profile/profile.toml", manifest("1.0", &groups, &[]));
    for (g, text) in files {
        src.insert(format!("profile/{g}.toml"), *text);
    }
    src
}

pub fn load(src: &MemorySource) -> Result<Profile, LoadError> {
    Profile::load(src, &test_schema(), &EngineTables::new())
}

/// Loads, expects failure, and returns the full message.
pub fn load_err(src: &MemorySource) -> String {
    match load(src) {
        Ok(_) => panic!("profile loaded but should have failed"),
        Err(e) => e.to_string(),
    }
}

pub fn float(v: f64) -> ProfileValue {
    ProfileValue::Float(v)
}
