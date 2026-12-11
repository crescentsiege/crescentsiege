#![allow(clippy::unwrap_used)]

use std::fs;

use cs_pack_core::folder::{AudioSource, FolderWalkError, TextureSource, is_metadata, walk};
use cs_pack_core::{AssetId, AssetIdError, AssetKind, FolderRuleTable, FolderRules, FolderRulesError, Role};
use proptest::prelude::*;
use serde::Deserialize;

fn rules(toml: &str) -> Result<FolderRules, FolderRulesError> {
    #[derive(Deserialize)]
    struct Descriptor {
        #[serde(default)]
        kinds: FolderRuleTable,
        #[serde(default)]
        roles: FolderRuleTable,
    }

    let Descriptor { kinds, roles } = toml::from_str(toml).unwrap();
    FolderRules::new(kinds, roles)
}

#[test]
fn pkg_082_infers_kinds_from_source_paths() {
    use AssetKind::*;

    let rules = FolderRules::default();
    for (id, expected) in [
        ("tables/items.toml", Some(Table)),
        ("tables/items.csv", Some(Table)),
        ("strings/en.toml", Some(Strings)),
        ("strings/locales/en.toml", Some(Strings)),
        ("profile/rules/a.luau", Some(Script)),
        ("profile/rules/combat/a.luau", Some(Script)),
        ("profile/a.toml", Some(Profile)),
        ("profile/rules/a.toml", Some(Profile)),
        ("profile/tables/a.schema.toml", Some(Profile)),
        ("a.ktx2", Some(Texture)),
        ("textures/a.png", Some(Texture)),
        ("a.tga", Some(Texture)),
        ("textures/fx/a.cstexseq", Some(Texture)),
        ("a.skel.glb", Some(Skeleton)),
        ("a.timeline.glb", Some(Animation)),
        ("a.part.glb", Some(Part)),
        ("a.skel.extra.glb", Some(Mesh)),
        ("models/a.glb", Some(Mesh)),
        ("models/a.csclips", Some(Animation)),
        ("models/a.csplug", Some(Plug)),
        ("models/a.cschr", Some(Character)),
        ("a.ttf", Some(Font)),
        ("a.otf", Some(Font)),
        ("sounds/x.ogg", Some(Sound)),
        ("music/x.ogg", Some(Music)),
        ("music/tracks/x.ogg", Some(Music)),
        ("assets/music/x.ogg", Some(Sound)),
        ("music/tracks/x.opus", Some(Music)),
        ("sounds/x.flac", Some(Sound)),
        ("sounds/x.wav", Some(Sound)),
        ("music/x.ktx2", Some(Texture)),
        ("x.luau", None),
        ("x.toml", None),
        ("x.csv", None),
        ("strings/x.csv", None),
        ("tables/x.cstbl", None),
        ("tools/raw", None),
        ("profile.toml/a", None),
    ] {
        assert_eq!(rules.kind_for(&id.parse().unwrap()), expected, "{id}");
    }
}

#[test]
fn pkg_082_audio_globs_override_the_default_kind_in_file_order() {
    let rules = rules(
        r#"
        [kinds]
        music = ["effects/**"]
        sound = ["effects/short.wav"]
        raw = ["effects/**"]
        "#,
    )
    .unwrap();
    for (path, kind) in [
        ("effects/intro.flac", AssetKind::Music),
        ("effects/short.wav", AssetKind::Sound),
        ("music/intro.opus", AssetKind::Music),
        ("effects/metadata.bin", AssetKind::Raw),
    ] {
        assert_eq!(rules.kind_for(&path.parse().unwrap()), Some(kind));
    }
}

#[test]
fn tex_030_rewrites_authoring_extensions_to_ktx2() {
    for (path, format) in [
        ("textures/a.b.png", TextureSource::Png),
        ("textures/a.b.tga", TextureSource::Tga),
    ] {
        let (actual, id) = TextureSource::resolve(&path.parse().unwrap()).unwrap().unwrap();
        assert_eq!(actual, format);
        assert_eq!(id.as_str(), "textures/a.b.ktx2");
    }
    for path in ["textures/a.ktx2", "textures/a.cstexseq", "a.png/b"] {
        assert_eq!(TextureSource::resolve(&path.parse().unwrap()).unwrap(), None);
    }
    let long_path = format!("{}.png", "a".repeat(AssetId::MAX_BYTES - 4));
    assert_eq!(
        TextureSource::resolve(&long_path.parse().unwrap()),
        Err(AssetIdError::TooLong(AssetId::MAX_BYTES + 1)),
    );
}

#[test]
fn auf_002_rewrites_audio_sources_to_opus_and_passes_native_flac_through() {
    for (path, encode_flac, expected) in [
        ("sound/a.b.wav", false, Some(AudioSource::Wav)),
        ("sound/a.b.ogg", false, Some(AudioSource::Vorbis)),
        ("sound/a.b.flac", true, Some(AudioSource::Flac)),
        ("sound/a.b.wav", true, Some(AudioSource::Wav)),
        ("sound/a.b.flac", false, None),
        ("sound/a.b.opus", true, None),
        ("sound/wav", true, None),
    ] {
        let resolved = AudioSource::resolve(&path.parse().unwrap(), encode_flac).unwrap();
        assert_eq!(resolved.as_ref().map(|(format, _)| *format), expected, "{path}");
        if let Some((_, id)) = resolved {
            assert_eq!(id.as_str(), "sound/a.b.opus", "{path}");
        }
    }
}

#[test]
fn pkg_082_kind_globs_supply_missing_kinds_in_file_order() {
    let rules = rules(
        r#"
        [kinds]
        script = ["tools/**"]
        raw = ["tools/*.bin", "assets/**/{readme,notice}.txt"]
        table = ["tables/*.cstbl"]
        "#,
    )
    .unwrap();
    for (id, expected) in [
        ("tools/a.bin", Some(AssetKind::Raw)),
        ("tools/deep/a.bin", Some(AssetKind::Script)),
        ("assets/readme.txt", Some(AssetKind::Raw)),
        ("assets/deep/notice.txt", Some(AssetKind::Raw)),
        ("tools/a.skel.glb", Some(AssetKind::Skeleton)),
        ("tables/items.cstbl", Some(AssetKind::Table)),
        ("other/a.bin", None),
    ] {
        assert_eq!(rules.kind_for(&id.parse().unwrap()), expected, "{id}");
    }
}

#[test]
fn pkg_083_role_defaults_and_last_matching_glob() {
    let rules = rules(
        r#"
        [roles]
        server = ["spawns/**", "tables/*.toml"]
        client = ["spawns/*.bin", "profile/rules/client.luau"]
        both = ["spawns/shared.bin"]
        "#,
    )
    .unwrap();
    for (id, expected) in [
        ("x.bin", Role::Both),
        ("profile/a.toml", Role::Both),
        ("profile/rules/a.luau", Role::Server),
        ("profile/rules/nested/a.luau", Role::Server),
        ("profile/rules/client.luau", Role::Client),
        ("profile/rules-other/a.luau", Role::Both),
        ("spawns/nested/a.bin", Role::Server),
        ("spawns/a.bin", Role::Client),
        ("spawns/shared.bin", Role::Both),
        ("tables/items.toml", Role::Server),
        ("tables/items.cstbl", Role::Both),
    ] {
        assert_eq!(rules.role_for(&id.parse().unwrap()), expected, "{id}");
    }

    let is_marked = |_: &AssetId| true;
    assert_eq!(
        rules.role_for_with_client_rule(&"profile/rules/a.luau".parse().unwrap(), is_marked),
        Role::Both
    );
    assert_eq!(
        rules.role_for_with_client_rule(&"profile/rules/client.luau".parse().unwrap(), is_marked),
        Role::Client
    );
}

#[test]
fn pkg_082_083_reports_invalid_descriptor_rules() {
    for (toml, expected) in [
        (
            "[kinds]\nunknown = []",
            "[kinds] rule \"unknown\": unknown asset kind",
        ),
        (
            "[roles]\nunknown = []",
            "[roles] rule \"unknown\": unknown asset role",
        ),
        (
            "[roles]\nserver = [\"[\"]",
            "[roles] rule \"server\": error parsing glob",
        ),
    ] {
        let message = rules(toml).unwrap_err().to_string();
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn pkg_080_walk_skips_metadata_files_only_where_reserved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for file in [
        "package.toml",
        "provenance.toml",
        "a.bin",
        "sub/package.toml",
        "sub/provenance.toml",
        "sub/b.bin",
        "nested/provenance.toml/c.bin",
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file).unwrap();
    }

    let mut visited = Vec::new();
    walk::<FolderWalkError>(root, "", &mut |path, id| {
        assert_eq!(fs::read_to_string(path).unwrap(), id.as_str());
        visited.push(id.as_str().to_owned());
        Ok(())
    })
    .unwrap();
    visited.sort();
    assert_eq!(
        visited,
        [
            "a.bin",
            // A directory named like a metadata file is walked, not skipped.
            "nested/provenance.toml/c.bin",
            "sub/b.bin",
            // `package.toml` is reserved only at the package root.
            "sub/package.toml",
        ]
    );

    assert!(is_metadata("", "package.toml".as_ref()));
    assert!(is_metadata("", "provenance.toml".as_ref()));
    assert!(is_metadata("sub/", "provenance.toml".as_ref()));
    assert!(!is_metadata("sub/", "package.toml".as_ref()));
    assert!(!is_metadata("", "a.bin".as_ref()));
}

proptest! {
    #[test]
    fn pkg_082_083_lookups_never_panic_on_valid_asset_ids(
        id in "[a-z0-9_.\\-/]{1,255}".prop_filter_map("valid asset ID", |id| id.parse::<AssetId>().ok()),
    ) {
        let rules = rules("[kinds]\nraw = [\"**\"]\n[roles]\nclient = [\"**/*.bin\"]").unwrap();
        let _ = FolderRules::default().kind_for(&id);
        let _ = FolderRules::default().role_for(&id);
        let _ = rules.kind_for(&id);
        let _ = rules.role_for(&id);
    }
}
