//! Loading a profile laid out as a folder (`FolderSource`), and the schema dump.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::fs;

use common::{manifest, test_schema};
use cs_profile::{EngineTables, FolderSource, Origin, Profile, ProfileSchema, ProfileSource};

#[test]
fn t_pkg_07_loads_a_profile_folder_with_provenance_sidecars() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("profile/tables")).unwrap();
    fs::create_dir_all(root.join("profile/rules")).unwrap();
    fs::write(
        root.join("profile/profile.toml"),
        manifest("1.0", &["movement"], &["mounts"]),
    )
    .unwrap();
    fs::write(
        root.join("profile/movement.toml"),
        "# Comments are fine.\nwalk_speed = 6.5\n",
    )
    .unwrap();
    fs::write(
        root.join("profile/tables/mounts.schema.toml"),
        "[[column]]\nname = \"id\"\ntype = \"u32\"\nkey = true\n",
    )
    .unwrap();
    fs::write(root.join("profile/rules/damage.luau"), "-- reserved, not read").unwrap();
    for id in [
        "package.toml",
        "provenance.toml",
        "profile/provenance.toml",
        "profile/tables/provenance.toml",
        "profile/rules/provenance.toml",
    ] {
        fs::write(root.join(id), "ignored metadata").unwrap();
    }

    let src = FolderSource::new(root);
    let p = Profile::load(&src, &test_schema(), &EngineTables::new()).unwrap();
    assert_eq!(p.float("movement.walk_speed"), Some(6.5));
    assert_eq!(
        p.origin("movement.walk_speed"),
        Some(&Origin::File("profile/movement.toml".to_owned()))
    );
    assert!(p.tables().schema("mounts").is_some());
    assert_eq!(src.list("profile/rules/").unwrap(), ["profile/rules/damage.luau"]);
    assert_eq!(
        src.list("").unwrap(),
        [
            "profile/movement.toml",
            "profile/profile.toml",
            "profile/rules/damage.luau",
            "profile/tables/mounts.schema.toml",
        ]
    );
    assert!(matches!(
        src.read("profile/provenance.toml", 1024),
        Err(cs_profile::SourceError::NotFound(_))
    ));

    // Errors name the asset ID, not a local path.
    fs::write(root.join("profile/movement.toml"), "walk_speed = 600\n").unwrap();
    let msg = Profile::load(&src, &test_schema(), &EngineTables::new())
        .unwrap_err()
        .to_string();
    assert!(msg.contains("profile/movement.toml: key `walk_speed`"), "{msg}");
    assert!(!msg.contains(&root.display().to_string()), "{msg}");
}

#[test]
fn dump_lists_every_entry() {
    let schema = test_schema();
    let dump = schema.dump();
    for e in schema.entries() {
        let line = dump
            .lines()
            .find(|l| l.starts_with(&format!("| `{}` |", e.name)))
            .unwrap_or_else(|| panic!("{} missing from dump:\n{dump}", e.name));
        assert!(line.contains(&e.description), "{line}");
        assert!(line.contains(&format!("`{}`", e.default)), "{line}");
        assert!(line.contains(e.kind.name()), "{line}");
    }
    assert_eq!(dump.lines().count(), schema.len() + 2);
    // The engine itself registers nothing yet: its dump is just the header.
    assert_eq!(ProfileSchema::new().dump().lines().count(), 2);
}

#[test]
fn registrars_build_a_schema() {
    fn movement(s: &mut ProfileSchema) -> Result<(), cs_profile::RegisterError> {
        s.register(cs_profile::Entry::constant(
            "movement.speed",
            cs_profile::ValueType::float(0.0, 10.0),
            1.0,
            "Speed.",
        ))
    }
    let s = ProfileSchema::from_registrars(&[movement]).unwrap();
    assert_eq!(s.len(), 1);
    assert!(ProfileSchema::from_registrars(&[movement, movement]).is_err());
}
