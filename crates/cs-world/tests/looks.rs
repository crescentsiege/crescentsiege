use std::{fs, process::Command};

use cs_formats::{
    character::{
        Skeleton,
        descriptor::{self, Character},
    },
    table::{
        NoResolver, RowInput, TableBuilder, Value,
        source::{self, SourceFormat, SourceOptions},
    },
};
use cs_pack_core::{AssetKind, BlobStore, Limits, ReleaseManifest, Resolver, Role, SupportedFormats};
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_world::looks::{self, LOOKS, LooksJoints, LooksTable, MAX_LOOKS_ROWS};
use tempfile::tempdir;

#[allow(clippy::unwrap_used)]
fn registries() -> (ProfileSchema, EngineTables) {
    (
        ProfileSchema::from_registrars(&[looks::register_profile]).unwrap(),
        EngineTables::from_registrars(&[looks::register_tables]).unwrap(),
    )
}

fn defaults() -> Profile {
    let (schema, tables) = registries();
    Profile::defaults(&schema, &tables)
}

#[test]
fn t_itm_02_looks_columns_at_limits_compile_from_toml_and_csv() {
    let profile = defaults();
    let schema = profile.tables().schema(LOOKS).unwrap();
    let label = "l".repeat(64);
    let char_id = format!("{}.cschr", "c".repeat(249));
    let pattern = format!("{}{{nn}}.part.glb", "p".repeat(242));
    let effect = format!("{}.csfxplug", "e".repeat(246));

    // Each row supplies every column. The third row leaves all defaulted columns out.
    let columns = [
        ("id", "0", "4294967295"),
        ("label", "", label.as_str()),
        ("character", "c.cschr", char_id.as_str()),
        ("body", "0", "65535"),
        ("face_pattern", "{nn}", pattern.as_str()),
        ("hair_pattern", "{nn}", pattern.as_str()),
        ("radius", "0.01", "1000"),
        ("height", "0.01", "1000"),
        ("joint_right", "-1", "1023"),
        ("joint_left", "-1", "1023"),
        ("joint_right_shield", "-1", "1023"),
        ("joint_left_shield", "-1", "1023"),
        ("joint_back", "-1", "1023"),
        ("joint_flag", "-1", "1023"),
        ("plug_scale", "own", "by_height"),
        ("effect_plug", "a.csfxplug", effect.as_str()),
        ("death_effect", "0", "4294967295"),
        ("sound_move", "0", "4294967295"),
        ("sound_attack", "0", "4294967295"),
        ("sound_struck", "0", "4294967295"),
        ("sound_breathe", "0", "4294967295"),
        ("sound_death_a", "0", "4294967295"),
        ("sound_death_b", "0", "4294967295"),
        ("opacity", "0", "1"),
        ("remove_on_death", "false", "true"),
        ("selectable", "false", "true"),
        ("name_always", "false", "true"),
        ("turns", "false", "true"),
        ("walk_on", "false", "true"),
    ];

    fn toml_cell(name: &str, value: &str) -> String {
        if matches!(
            name,
            "label" | "character" | "face_pattern" | "hair_pattern" | "effect_plug" | "plug_scale"
        ) {
            format!("{name} = \"{value}\"\n")
        } else {
            format!("{name} = {value}\n")
        }
    }

    let mut toml = format!(
        "[[row]]\n{}[[row]]\n{}",
        columns
            .iter()
            .map(|(k, lo, _)| toml_cell(k, lo))
            .collect::<String>(),
        columns
            .iter()
            .map(|(k, _, hi)| toml_cell(k, hi))
            .collect::<String>(),
    );
    toml.push_str("[[row]]\nid = 1\ncharacter = 'c.cschr'\n");
    let csv = format!(
        "{}\n{}\n{}\n1,,c.cschr{}\n",
        columns.iter().map(|(k, _, _)| *k).collect::<Vec<_>>().join(","),
        columns.iter().map(|(_, lo, _)| *lo).collect::<Vec<_>>().join(","),
        columns.iter().map(|(_, _, hi)| *hi).collect::<Vec<_>>().join(","),
        ",".repeat(columns.len() - 3),
    );
    let compile = |file, data: &str, format| {
        source::compile_format(
            schema,
            file,
            data.as_bytes(),
            format,
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap()
        .bytes
    };
    let bytes = compile("tables/looks.toml", &toml, SourceFormat::Toml);
    assert_eq!(bytes, compile("tables/looks.csv", &csv, SourceFormat::Csv));
    let looks = LooksTable::open(profile.tables(), &bytes).unwrap();
    assert_eq!(looks.get(0).unwrap().radius, Some(0.01));
    let high = looks.get(u32::MAX).unwrap();
    assert_eq!(high.character, char_id);
    assert_eq!(high.label, label);
    assert_eq!(high.body, u16::MAX);
    assert_eq!(high.face_pattern, Some(pattern.as_str()));
    assert_eq!(high.height, Some(1000.0));
    assert_eq!(high.joint_flag, 1023);
    assert_eq!(high.plug_scale, 1);
    assert_eq!(high.death_effect, Some(u32::MAX));
    assert_eq!(high.sound_death_b, Some(u32::MAX));
    let fallback = looks.get(1).unwrap();
    assert_eq!(
        (
            fallback.label,
            fallback.body,
            fallback.joint_right,
            fallback.plug_scale
        ),
        ("", 0, -1, 0)
    );
    assert_eq!(
        (fallback.face_pattern, fallback.hair_pattern, fallback.effect_plug),
        (None, None, None)
    );
    assert_eq!((fallback.radius, fallback.height), (None, None));
    assert_eq!((fallback.death_effect, fallback.sound_move), (None, None));
    assert_eq!(fallback.opacity, 1.0);
    assert!(
        !fallback.remove_on_death
            && fallback.selectable
            && !fallback.name_always
            && fallback.turns
            && !fallback.walk_on
    );
    assert_eq!(looks.for_character("c.cschr").unwrap().id, 0);
    assert!(looks.for_character("missing.cschr").is_none());
    assert!(looks.get(2).is_none());
}

#[test]
fn t_itm_02_looks_row_limit() {
    let profile = defaults();
    let schema = profile.tables().schema(LOOKS).unwrap();
    for count in [MAX_LOOKS_ROWS, MAX_LOOKS_ROWS + 1] {
        let mut builder = TableBuilder::new(schema);
        for id in 0..count {
            builder.push_row(
                RowInput::new(())
                    .with("id", id as u32)
                    .with("character", "looks/example.cschr"),
            );
        }
        let built = builder.finish(&NoResolver).unwrap();
        let result = LooksTable::open(profile.tables(), built.bytes());
        if count == MAX_LOOKS_ROWS {
            assert!(result.is_ok());
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("100001 rows exceed the limit of 100000")
            );
        }
    }
}

#[test]
fn t_itm_06_looks_profile_defaults_custom_slots_and_validation() {
    let (schema, tables) = registries();
    let profile = Profile::defaults(&schema, &tables);
    let names: Vec<_> = profile
        .list(looks::PART_SLOTS)
        .unwrap()
        .iter()
        .map(|value| match value {
            cs_profile::ProfileValue::Str(value) => value.as_str(),
            other => panic!("expected a string, got {other:?}"),
        })
        .collect();
    assert_eq!(names, ["upper", "lower", "face", "hands", "feet", "hair"]);
    assert_eq!(profile.str(looks::FACE_SLOT), Some("face"));
    assert_eq!(profile.str(looks::HAIR_SLOT), Some("hair"));

    let mut source = MemorySource::new();
    source.insert(
        "profile/profile.toml",
        b"name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks']\n",
    );
    let load = |source: &MemorySource| Profile::load(source, &schema, &tables);
    let title = "x".repeat(32);
    source.insert(
        "profile/looks.toml",
        format!("part_slots = ['{title}', 'wig']\nface_slot = '{title}'\nhair_slot = 'wig'\n").into_bytes(),
    );
    let profile = load(&source).unwrap();
    looks::validate_profile(&profile).unwrap();
    let bytes = compile_looks(
        &profile,
        r#"
[[row]]
id = 1
character = "looks/1.cschr"
face_pattern = "parts/face{nn}.part.glb"
hair_pattern = "parts/hair{nn}.part.glb"

[[row]]
id = 2
character = "looks/2.cschr"
face_pattern = "parts/face{nn}.part.glb"
"#,
    );
    let table = LooksTable::open(profile.tables(), &bytes).unwrap();
    let mut descriptor = Character::new("s", "t", "c");
    descriptor
        .parts
        .insert("wig".into(), "parts/default.part.glb".into());
    let parts = table
        .get(1)
        .unwrap()
        .dress_parts(&descriptor, &profile, Some(7), Some(99));
    assert_eq!(parts.get(&title).unwrap(), "parts/face07.part.glb");
    assert_eq!(parts.get("wig").unwrap(), "parts/hair99.part.glb");
    let parts = table
        .get(2)
        .unwrap()
        .dress_parts(&descriptor, &profile, Some(0), Some(100));
    assert_eq!(parts.get(&title).unwrap(), "parts/face00.part.glb");
    assert_eq!(parts.get("wig").unwrap(), "parts/default.part.glb");

    for invalid in [
        "part_slots = []",
        "part_slots = ['TooLongTooLongTooLongTooLongTooLong']",
        "face_slot = 'TooLongTooLongTooLongTooLongTooLong'",
    ] {
        source.insert("profile/looks.toml", invalid.as_bytes());
        assert!(load(&source).is_err(), "{invalid}");
    }
    for (invalid, key) in [
        ("part_slots = ['Upper']", looks::PART_SLOTS),
        ("face_slot = 'a-b'", looks::FACE_SLOT),
        ("hair_slot = ''", looks::HAIR_SLOT),
    ] {
        source.insert("profile/looks.toml", invalid.as_bytes());
        assert!(
            looks::validate_profile(&load(&source).unwrap())
                .unwrap_err()
                .contains(key)
        );
    }
}

#[allow(clippy::unwrap_used)]
fn compile_looks(profile: &Profile, toml: &str) -> Vec<u8> {
    source::compile_format(
        profile.tables().schema(LOOKS).unwrap(),
        "tables/looks.toml",
        toml.as_bytes(),
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes
}

#[test]
fn t_itm_06_synthetic_build_release_load_and_dress() {
    let package = tempdir().unwrap();
    let store_dir = tempdir().unwrap();
    let inventory = cs_testdata::generate_with_looks(package.path()).unwrap();
    let store_arg = store_dir.path().to_str().unwrap();
    let pack = |args: &[&str]| {
        let output = Command::new(env!("CARGO"))
            .args([
                "run",
                "--quiet",
                "--manifest-path",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"),
                "-p",
                "cs-pack",
                "--",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cs-pack {:?}: {}",
            args.first(),
            String::from_utf8_lossy(&output.stderr)
        );
    };
    pack(&["build", package.path().to_str().unwrap(), "--out", store_arg]);
    pack(&[
        "release",
        "--out",
        store_arg,
        "--realm",
        "synthetic-test",
        "--channel",
        "live",
        "--number",
        "1",
        "--created",
        "2026-01-01T00:00:00Z",
        "--package",
        "test.synthetic@1.0.0",
    ]);

    let limits = Limits::default();
    let store = BlobStore::new(store_dir.path(), limits);
    let frame = fs::read(store_dir.path().join("channels/live.release")).unwrap();
    let release = ReleaseManifest::decode_zstd(&frame, store.limits()).unwrap();
    let mut formats = SupportedFormats::new();
    for kind in inventory.counts.keys() {
        let kind = kind.parse::<AssetKind>().unwrap();
        let format = match kind {
            AssetKind::Mesh => cs_formats::mesh::FORMAT_VERSION,
            AssetKind::Part => cs_formats::character::part::FORMAT_VERSION,
            // PKG-051: no plug here is skeletal, so the package records plug 3.
            AssetKind::Plug => cs_formats::character::plug::BASE_FORMAT_VERSION,
            // TBL-005, TBL-006: a table with a compound column (`equipment_slots`' `companions`) is version 2.
            AssetKind::Table => {
                formats.support(
                    kind,
                    u32::from(cs_formats::table::FORMAT_VERSION)
                        ..=u32::from(cs_formats::table::EXTENDED_FORMAT_VERSION),
                );
                continue;
            }
            _ => 1,
        };
        formats.support(kind, format..=format);
    }
    let resolver = Resolver::resolve(&release, &store, &formats).unwrap();
    let read = |id: &str| resolver.read(&id.parse().unwrap()).unwrap();
    let mut source = MemorySource::new();
    for asset in resolver.assets_for(Role::Client) {
        let entry = asset.entry();
        let id = entry.id.as_str();
        if id.starts_with("profile/") || id == "tables/looks.cstbl" {
            if id == "tables/looks.cstbl" {
                assert_eq!(entry.role, Role::Client);
            }
            source.insert(id, read(id));
        }
    }
    let (schema, tables) = registries();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    let looks = LooksTable::open_from(profile.tables(), &source).unwrap();
    let effects = profile
        .tables()
        .open("effects", &read("tables/effects.cstbl"))
        .unwrap();
    assert_eq!(
        effects.get(1u32).unwrap().get("label"),
        Some(Value::Str("Silent synthetic effect"))
    );

    let player = looks.for_character("looks/1.cschr").unwrap();
    assert_eq!(player.id, 1);
    assert_eq!(player.death_effect, Some(1));
    let character = descriptor::parse(&read(player.character)).unwrap();
    let skeleton = Skeleton::from_slice(&read(&character.skeleton)).unwrap();
    assert_eq!(looks.resolve_joints(player.id, &skeleton).unwrap().right, 7);
    assert_eq!(
        player.dress_parts(&character, &profile, None, None),
        character.parts
    );
    for number in [0, 7, 99] {
        let parts = player.dress_parts(&character, &profile, Some(number), Some(number));
        assert_eq!(parts["face"], format!("looks/parts/face{number:02}.part.glb"));
        assert_eq!(parts["hair"], format!("looks/parts/hair{number:02}.part.glb"));
        assert_eq!(parts["upper"], character.parts["upper"]);
        if number < 99 {
            assert_ne!(read(&parts["face"]), read(&parts["hair"]));
        }
    }
    let face_removed = player.dress_parts(&character, &profile, Some(100), Some(7));
    assert!(!face_removed.contains_key("face"));
    assert!(face_removed.contains_key("hair"));
    let hair_removed = player.dress_parts(&character, &profile, Some(0), Some(100));
    assert!(hair_removed.contains_key("face"));
    assert!(!hair_removed.contains_key("hair"));

    for id in [2, 3] {
        let row = looks.get(id).unwrap();
        let descriptor = descriptor::parse(&read(row.character)).unwrap();
        assert_eq!(
            row.dress_parts(&descriptor, &profile, Some(100), Some(100)),
            descriptor.parts
        );
        if id == 3 {
            assert_eq!(descriptor.parts.len(), 1);
            let part = cs_formats::character::part::read(&read(&descriptor.parts["upper"])).unwrap();
            assert_eq!(part.lods[0].as_ref().unwrap().len(), 3);
        }
    }
    // Rebuild from a precompiled input using the folder package's explicit kind rule.
    fs::remove_file(package.path().join("tables/looks.toml")).unwrap();
    fs::write(
        package.path().join("tables/looks.cstbl"),
        read("tables/looks.cstbl"),
    )
    .unwrap();
    let package_toml = package.path().join("package.toml");
    let mut rules = fs::read_to_string(&package_toml).unwrap();
    rules.push_str(
        r#"
[kinds]
table = ["tables/looks.cstbl"]
"#,
    );
    fs::write(package_toml, rules).unwrap();
    pack(&["build", package.path().to_str().unwrap(), "--out", store_arg]);
}

#[test]
fn t_itm_02_looks_joint_overrides_use_skeleton_bounds() {
    struct Joints;
    impl descriptor::JointNames for Joints {
        fn joint_index(&self, _: &str) -> Option<usize> {
            None
        }
        fn joint_count(&self) -> usize {
            8
        }
    }

    let profile = defaults();
    let bytes = compile_looks(
        &profile,
        r#"
[[row]]
id = 1
character = "looks/1.cschr"
joint_right = 7
joint_left = 8
joint_right_shield = 1023
joint_left_shield = -1
joint_back = 0
joint_flag = 8
"#,
    );
    let table = LooksTable::open(profile.tables(), &bytes).unwrap();
    let expected = LooksJoints {
        right: 7,
        left: -1,
        right_shield: -1,
        left_shield: -1,
        back: 0,
        flag: -1,
    };
    assert_eq!(table.resolve_joints(1, &Joints), Some(expected));
    assert_eq!(table.resolve_joints(1, &Joints), Some(expected));
    assert!(table.resolve_joints(2, &Joints).is_none());
}
