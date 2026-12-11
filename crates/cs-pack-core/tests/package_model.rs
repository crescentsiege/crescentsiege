use std::{collections::BTreeMap, fs, path::Path};

use cs_pack_core::{
    AssetId, AssetIdError, AssetKind, BlobHash, BlobStore, Error, Limit, Limits, PackageAsset,
    PackageBuilder, PackageDependency, PackageManifest, PackageName, Role, package::Licence,
};
use proptest::prelude::*;

const EMPTY_MANIFEST: &str = r#"{"format_version":1,"name":"example","version":"1.2.3","depends":[],"overlays":[],"remove":[],"assets":[]}"#;
const SHARED: &[u8] = b"shared bytes between packages";

#[test]
fn t_pkg_01_invalid_asset_ids() {
    for (input, error) in [
        ("A", AssetIdError::InvalidCharacter('A')),
        ("x/../y", AssetIdError::DotSegment),
        ("x/./y", AssetIdError::DotSegment),
        ("x//y", AssetIdError::EmptySegment),
        ("/x", AssetIdError::EmptySegment),
        ("x/", AssetIdError::EmptySegment),
        ("", AssetIdError::EmptySegment),
        ("x/é", AssetIdError::InvalidCharacter('é')),
        ("x\\y", AssetIdError::InvalidCharacter('\\')),
    ] {
        assert_eq!(input.parse::<AssetId>(), Err(error));
    }
    assert_eq!(
        "x".repeat(256).parse::<AssetId>(),
        Err(AssetIdError::TooLong(256))
    );
    assert!("x".repeat(255).parse::<AssetId>().is_ok());
}

#[test]
fn t_pkg_01_size_limits_reject_forged_headers_and_declared_sizes() {
    const TEN_GIB: u64 = 10 * 1024 * 1024 * 1024;
    // A standard single-segment header with a 64-bit content size and no blocks.
    // Reaching the limit error requires no decompression or output reservation.
    let mut header = vec![0x28, 0xb5, 0x2f, 0xfd, 0xe0];
    header.extend_from_slice(&TEN_GIB.to_le_bytes());
    assert_eq!(
        zstd::zstd_safe::get_frame_content_size(&header).unwrap(),
        Some(TEN_GIB)
    );
    let directory = tempfile::tempdir().unwrap();
    let limits = Limits::default();
    let store = BlobStore::new(directory.path(), limits);
    let hash = BlobHash::digest(b"");
    let path = store.blob_path(hash);
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    // This path does not yet exist. The declared size is checked before opening it.
    assert!(matches!(
        store.read(hash, TEN_GIB),
        Err(Error::LimitExceeded {
            limit: Limit::AssetSize,
            actual: TEN_GIB,
            ..
        })
    ));
    fs::write(path, &header).unwrap();
    assert!(matches!(
        store.read(hash, 0),
        Err(Error::LimitExceeded {
            limit: Limit::AssetSize,
            actual: TEN_GIB,
            ..
        })
    ));
    for result in [
        PackageManifest::decode_zstd(&header, &limits),
        PackageManifest::read(&store, hash),
    ] {
        assert!(matches!(
            result,
            Err(Error::LimitExceeded {
                limit: Limit::ManifestSize,
                actual: TEN_GIB,
                ..
            })
        ));
    }
}

#[test]
fn t_pkg_01_build_and_json_limits() {
    let limits = Limits {
        max_asset_size: 4,
        max_manifest_size: (EMPTY_MANIFEST.len() - 1) as u64,
        max_assets_per_package: 1,
        ..Limits::default()
    };
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), limits);
    let mut builder = PackageBuilder::new(&store, "example".parse().unwrap(), "1.2.3".parse().unwrap());
    assert!(matches!(
        builder.add_asset(source("oversize", b"12345", false)),
        Err(Error::LimitExceeded {
            limit: Limit::AssetSize,
            ..
        })
    ));
    assert!(matches!(
        store.write(b"12345", false),
        Err(Error::LimitExceeded {
            limit: Limit::AssetSize,
            ..
        })
    ));
    assert!(matches!(
        builder.build(),
        Err(Error::LimitExceeded {
            limit: Limit::ManifestSize,
            ..
        })
    ));
    assert!(!directory.path().join("blobs").exists());
    assert!(matches!(
        PackageManifest::decode_json(EMPTY_MANIFEST.as_bytes(), &limits),
        Err(Error::LimitExceeded {
            limit: Limit::ManifestSize,
            ..
        })
    ));

    let limits = Limits {
        max_manifest_size: 4096,
        ..limits
    };
    let store = BlobStore::new(directory.path(), limits);
    let mut builder = PackageBuilder::new(&store, "example".parse().unwrap(), "1.2.3".parse().unwrap());
    builder.add_asset(source("first", b"1234", false)).unwrap();
    assert!(matches!(
        builder.add_asset(source("second", b"", false)),
        Err(Error::LimitExceeded {
            limit: Limit::AssetsPerPackage,
            ..
        })
    ));
    assert_eq!(builder.build().unwrap().0.assets().len(), 1);

    // Neither object is a valid asset. The size of the array is checked before
    // allocating its entries or attempting to decode their fields.
    let too_many = EMPTY_MANIFEST.replace(r#""assets":[]"#, r#""assets":[{},{}]"#);
    assert!(matches!(
        PackageManifest::decode_json(too_many.as_bytes(), &limits),
        Err(Error::LimitExceeded {
            limit: Limit::AssetsPerPackage,
            ..
        })
    ));
}

#[test]
fn t_pkg_02_deduplicates_and_builds_identical_files_regardless_of_asset_order() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let store = BlobStore::new(first.path(), Limits::default());
    let other = BlobStore::new(second.path(), Limits::default());
    let unique = b"another asset";
    let assets = [
        ("z", SHARED, false),
        ("b", unique.as_slice(), false),
        ("a", SHARED, true),
    ];

    let (manifest, hash) = build(&store, "example.first", &assets);
    let original = stored_files(first.path());
    assert_eq!(original.len(), 3);
    assert_eq!(build(&store, "example.first", &assets), (manifest.clone(), hash));
    assert_eq!(stored_files(first.path()), original);

    let reversed = [assets[2], assets[1], assets[0]];
    assert_eq!(
        build(&other, "example.first", &reversed),
        (manifest.clone(), hash)
    );
    assert_eq!(stored_files(second.path()), original);
    assert_eq!(PackageManifest::read(&store, hash).unwrap(), manifest);
    assert_eq!(
        PackageManifest::decode_zstd(&fs::read(store.blob_path(hash)).unwrap(), store.limits()).unwrap(),
        manifest
    );
    assert_eq!(
        BlobHash::digest(&manifest.encode_json(store.limits()).unwrap()),
        hash
    );

    let (next, _) = build(&store, "example.next", &[("different/id", SHARED, false)]);
    let shared = BlobHash::digest(SHARED);
    assert_eq!(next.assets()[0].hash, shared);
    assert_eq!(next.assets()[0].stored_size, manifest.assets()[0].stored_size);
    assert_eq!(store.read_asset(&next.assets()[0]).unwrap(), SHARED);
    assert_eq!(stored_files(first.path()).len(), original.len() + 1);
    let hex = shared.to_string();
    assert_eq!(
        store.blob_path(shared),
        first.path().join("blobs").join(&hex[..2]).join(hex)
    );
}

#[test]
fn concurrent_writers_keep_the_first_published_representation() {
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let bytes = b"shared content with a concurrent write".repeat(1024);
    let start = std::sync::Barrier::new(2);
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            start.wait();
            store.write(&bytes, true).unwrap()
        });
        let second = scope.spawn(|| {
            start.wait();
            store.write(&bytes, false).unwrap()
        });
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(first, second);
    assert_eq!(store.read(first.hash, first.size).unwrap(), bytes);
    assert_eq!(stored_files(directory.path()).len(), 1);
}

#[test]
fn verifies_sizes_and_hash_and_rejects_broken_frames() {
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let (manifest, manifest_hash) = build(&store, "example", &[("data", b"abc", false)]);
    let entry = &manifest.assets()[0];
    let path = store.blob_path(entry.hash);
    let original = fs::read(&path).unwrap();
    assert_eq!(
        zstd::zstd_safe::get_frame_content_size(&original).unwrap(),
        Some(entry.size)
    );
    assert_eq!(
        zstd::zstd_safe::find_frame_compressed_size(&original),
        Ok(original.len())
    );
    assert!(matches!(
        store.read(entry.hash, entry.size + 1),
        Err(Error::SizeMismatch { .. })
    ));

    let truncated = &original[..original.len() - 1];
    fs::write(&path, truncated).unwrap();
    assert!(matches!(
        store.read_asset(entry),
        Err(Error::StoredSizeMismatch { .. })
    ));
    assert!(store.read(entry.hash, entry.size).is_err());
    for trailer in [original.as_slice(), b"x".as_slice()] {
        fs::write(&path, [&original, trailer].concat()).unwrap();
        assert!(matches!(
            store.read(entry.hash, entry.size),
            Err(Error::InvalidFrame(_))
        ));
    }

    let different = store.write(b"xyz", false).unwrap();
    fs::copy(store.blob_path(different.hash), &path).unwrap();
    assert!(matches!(store.read_asset(entry), Err(Error::HashMismatch { .. })));
    assert!(matches!(
        store.write(b"abc", false),
        Err(Error::HashMismatch { .. })
    ));
    fs::copy(&path, store.blob_path(manifest_hash)).unwrap();
    assert!(matches!(
        PackageManifest::read(&store, manifest_hash),
        Err(Error::HashMismatch { .. })
    ));

    let empty = store.write(b"", false).unwrap();
    assert_eq!(store.read(empty.hash, 0).unwrap(), b"");
    assert_eq!(
        empty.hash.to_string(),
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
}

#[test]
fn uses_the_configured_level_and_level_one_for_already_compressed_assets() {
    let directory = tempfile::tempdir().unwrap();
    let default = BlobStore::new(directory.path().join("default"), Limits::default());
    let level_one = BlobStore::new(directory.path().join("one"), Limits::default())
        .with_compression_level(1)
        .unwrap();
    let flagged = BlobStore::new(directory.path().join("flagged"), Limits::default());
    assert!(matches!(
        default.clone().with_compression_level(i32::MAX),
        Err(Error::CompressionLevel(_))
    ));

    let bytes: Vec<_> = (0..4096_u32)
        .flat_map(|n| n.to_le_bytes().into_iter().chain((n % 32).to_le_bytes()))
        .collect();
    let normal = default.write(&bytes, false).unwrap();
    let fast = level_one.write(&bytes, false).unwrap();
    let precompressed = flagged.write(&bytes, true).unwrap();
    let read = |store: &BlobStore| fs::read(store.blob_path(normal.hash)).unwrap();
    assert_eq!(fast, precompressed);
    assert_eq!(read(&level_one), read(&flagged));
    assert_ne!(read(&default), read(&level_one));
}

#[test]
fn canonical_json_uses_fixed_field_order_types_and_profile_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let mut builder = PackageBuilder::new(
        &store,
        "example.add-on".parse().unwrap(),
        "1.2.3-rc.1+hash".parse().unwrap(),
    );
    builder.set_profile_api(Some(3));
    builder.add_dependency(PackageDependency {
        name: "example.shared".parse().unwrap(),
        requirement: "^1.0".parse().unwrap(),
    });
    builder.add_overlay("example.base".parse().unwrap());
    builder.add_removal("obsolete/asset".parse().unwrap());
    builder
        .add_asset(PackageAsset {
            kind: AssetKind::Script,
            format: 2,
            role: Role::Server,
            ..source("profile/rules", b"abc", false)
        })
        .unwrap();
    let (manifest, _) = builder.build().unwrap();
    let entry = &manifest.assets()[0];
    let expected = format!(
        concat!(
            r#"{{"format_version":1,"name":"example.add-on","version":"1.2.3-rc.1+hash","profile_api":3,"#,
            r#""depends":[{{"name":"example.shared","requirement":"^1.0"}}],"overlays":["example.base"],"#,
            r#""remove":["obsolete/asset"],"assets":[{{"id":"profile/rules","hash":"{}","size":3,"stored_size":{},"#,
            r#""kind":"script","format":2,"role":"server"}}]}}"#,
        ),
        entry.hash, entry.stored_size
    );
    assert_eq!(manifest.encode_json(store.limits()).unwrap(), expected.as_bytes());
    assert_eq!(
        PackageManifest::decode_json(expected.as_bytes(), store.limits()).unwrap(),
        manifest
    );
    assert!(manifest.carries_profile());
    assert_eq!(manifest.profile_api(), Some(3));
    assert_eq!(manifest.format_version(), 1);

    let (elsewhere, _) = build(
        &store,
        "elsewhere",
        &[("profile", b"", false), ("other/profile/rules", b"", false)],
    );
    assert!(!elsewhere.carries_profile());
    assert_eq!(elsewhere.profile_api(), None);
    let empty = PackageManifest::decode_json(EMPTY_MANIFEST.as_bytes(), store.limits()).unwrap();
    assert_eq!(
        empty.encode_json(store.limits()).unwrap(),
        EMPTY_MANIFEST.as_bytes()
    );
}

#[test]
fn manifest_rejects_invalid_schema_values_and_asset_order() {
    let limits = Limits::default();
    let hash = BlobHash::digest(b"").to_string();
    let asset = |id| {
        format!(
            r#"{{"id":"{id}","hash":"{hash}","size":0,"stored_size":9,"kind":"raw","format":1,"role":"both"}}"#
        )
    };
    let with_assets =
        |assets: &str| EMPTY_MANIFEST.replace(r#""assets":[]"#, &format!(r#""assets":[{assets}]"#));
    let first = asset("a");
    let second = asset("z");
    let valid = with_assets(&first);
    assert!(matches!(
        PackageManifest::decode_json(with_assets(&format!("{second},{first}")).as_bytes(), &limits),
        Err(Error::UnsortedAssetId(_))
    ));
    assert!(matches!(
        PackageManifest::decode_json(with_assets(&format!("{first},{first}")).as_bytes(), &limits),
        Err(Error::DuplicateAssetId(_))
    ));
    assert!(matches!(
        PackageManifest::decode_json(
            valid
                .replace(r#""format_version":1"#, r#""format_version":3"#)
                .as_bytes(),
            &limits
        ),
        Err(Error::UnsupportedManifestVersion(3))
    ));
    assert!(matches!(
        PackageManifest::decode_json(
            valid.replace(r#""size":0"#, r#""size":268435457"#).as_bytes(),
            &limits
        ),
        Err(Error::LimitExceeded {
            limit: Limit::AssetSize,
            ..
        })
    ));
    for invalid in [
        valid.replace(r#""name":"example""#, r#""name":"Example""#),
        valid.replace(r#""name":"example""#, r#""name":"""#),
        valid.replace(r#""version":"1.2.3""#, r#""version":"1.2""#),
        valid.replace(
            r#""depends":[]"#,
            r#""depends":[{"name":"example.base","requirement":"^"}]"#,
        ),
        valid.replace(
            r#""depends":[]"#,
            r#""depends":[{"name":"other","requirement":"*","extra":0}]"#,
        ),
        valid.replace(r#""depends":[]"#, r#""depends":[["other","*"]]"#),
        valid.replace(r#""overlays":[]"#, r#""overlays":["a/b"]"#),
        valid.replace(r#""remove":[]"#, r#""remove":["../a"]"#),
        valid.replace(&hash, &hash.to_uppercase()),
        valid.replace(r#""kind":"raw""#, r#""kind":"unknown""#),
        valid.replace(r#""kind":"raw""#, r#""kind":{"raw":null}"#),
        valid.replace(r#""role":"both""#, r#""role":"unknown""#),
        valid.replace(r#""format":1"#, r#""format":1.0"#),
        valid.replace(r#""format":1"#, r#""format":1,"extra":0"#),
        valid.replace(r#""format":1"#, r#""format":1,"format":1"#),
        valid.replace(r#""assets":"#, r#""extra":0,"assets":"#),
        with_assets(&format!(r#"["a","{hash}",0,9,"raw",1,"both"]"#)),
        r#"[1,"example","1.2.3",null,[],[],[],[]]"#.to_owned(),
    ] {
        assert!(
            PackageManifest::decode_json(invalid.as_bytes(), &limits).is_err(),
            "{invalid}"
        );
    }
    assert!(PackageManifest::decode_json(b"{\xff}", &limits).is_err());
}

#[test]
fn builder_rejects_duplicate_ids_before_writing_blobs() {
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let mut builder = PackageBuilder::new(&store, "example".parse().unwrap(), "1.2.3".parse().unwrap());
    builder.add_asset(source("same", b"abc", false)).unwrap();
    builder.add_asset(source("same", b"xyz", true)).unwrap();
    assert!(matches!(builder.build(), Err(Error::DuplicateAssetId(_))));
    assert!(!directory.path().join("blobs").exists());
}

#[test]
fn pkg_010_asset_id_displays_its_text() {
    let id: AssetId = "zones/plains/terrain.cster".parse().unwrap();
    assert_eq!(id.to_string(), "zones/plains/terrain.cster");
}

#[test]
fn pkg_030_package_name_displays_its_text() {
    let name: PackageName = "example.add-on".parse().unwrap();
    assert_eq!(name.to_string(), "example.add-on");
}

#[test]
fn pkg_084_licence_keeps_its_identifier() {
    let licence: Licence = "OFL-1.1".parse().unwrap();
    assert_eq!(licence.as_str(), "OFL-1.1");
}

#[test]
fn pkg_073_limits_name_themselves_in_errors() {
    for (limit, text) in [
        (Limit::AssetSize, "asset byte size"),
        (Limit::ManifestSize, "manifest byte size"),
        (Limit::AssetsPerPackage, "assets per package"),
        (Limit::PackagesPerRelease, "packages per release"),
    ] {
        assert_eq!(limit.to_string(), text);
    }
    let limits = Limits {
        max_asset_size: 4,
        ..Limits::default()
    };
    let directory = tempfile::tempdir().unwrap();
    let error = BlobStore::new(directory.path(), limits)
        .write(b"12345", false)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "asset byte size is 5, exceeding the configured limit of 4"
    );
}

#[test]
fn pkg_032_manifest_errors_name_the_expected_shape() {
    let limits = Limits::default();
    for (manifest, expected) in [
        ("[]".to_owned(), "expected a manifest object or entries array"),
        (
            EMPTY_MANIFEST.replace(r#""depends":[]"#, r#""depends":{}"#),
            "expected an array of JSON objects",
        ),
        (
            EMPTY_MANIFEST.replace(r#""depends":[]"#, r#""depends":[["other","*"]]"#),
            "expected a JSON object",
        ),
        (
            EMPTY_MANIFEST.replace(r#""name":"example""#, r#""name":1"#),
            "expected a valid package name",
        ),
    ] {
        let error = PackageManifest::decode_json(manifest.as_bytes(), &limits).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[test]
fn pkg_021_frames_announcing_a_window_beyond_their_size_are_refused() {
    // 16 KiB, more than one 8 KiB output chunk, so zstd decodes it as a stream and checks the window.
    let content: Vec<u8> = (0..16_384_u32).map(|n| (n * 7 % 251) as u8).collect();
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default());
    let hash = BlobHash::digest(&content);
    let path = store.blob_path(hash);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    // Window descriptor 0x20 announces 2^14 bytes, the content size; 0x28 announces 2^15.
    fs::write(&path, raw_frame(&content, 0x20)).unwrap();
    assert_eq!(store.read(hash, 16_384).unwrap(), content);
    fs::write(&path, raw_frame(&content, 0x28)).unwrap();
    assert!(matches!(store.read(hash, 16_384), Err(Error::Io(_))));
}

#[test]
fn pkg_073_blob_reads_reserve_no_more_than_the_declared_size() {
    let directory = tempfile::tempdir().unwrap();
    let store = BlobStore::new(directory.path(), Limits::default())
        .with_compression_level(1)
        .unwrap();
    // Two full 8 KiB decoder chunks and a partial third.
    let bytes: Vec<u8> = (0..20_000_u32)
        .map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let info = store.write(&bytes, false).unwrap();
    let read = store.read(info.hash, info.size).unwrap();
    assert_eq!(read, bytes);
    assert_eq!(read.capacity(), bytes.len());
}

proptest! {
    #[test]
    fn asset_id_validation_matches_the_grammar(
        candidate in prop_oneof![
            any::<String>(),
            "[a-zA-Z0-9_.\\-/]{0,280}",
            "[a-z0-9_.\\-]{1,16}(/[a-z0-9_.\\-]{1,16}){0,16}",
        ],
    ) {
        let matches_grammar = (1..=255).contains(&candidate.len())
            && candidate.split('/').all(|part| {
                !["", ".", ".."].contains(&part)
                    && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
            });
        let parsed = candidate.parse::<AssetId>();
        prop_assert_eq!(parsed.is_ok(), matches_grammar);
        if let Ok(id) = parsed {
            prop_assert_eq!(id.as_str(), candidate.as_str());
        }
    }

    #[test]
    fn package_manifest_encode_decode_round_trip(
        version in (any::<u64>(), any::<u64>(), any::<u64>()),
        profile_api in proptest::option::of(any::<u32>()),
        assets in proptest::collection::btree_map(
            "[a-z0-9]{1,5}",
            (proptest::collection::vec(any::<u8>(), 0..40), any::<u32>(), any::<bool>(), 0_u8..3),
            0..8,
        ),
    ) {
        let directory = tempfile::tempdir().unwrap();
        let store = BlobStore::new(directory.path(), Limits::default()).with_compression_level(1).unwrap();
        let mut builder = PackageBuilder::new(
            &store,
            "test.generated".parse().unwrap(),
            semver::Version::new(version.0, version.1, version.2),
        );
        builder.set_profile_api(profile_api);
        for (id, (bytes, format, compressed, role)) in assets.iter().rev() {
            builder.add_asset(PackageAsset {
                format: *format,
                role: [Role::Client, Role::Server, Role::Both][usize::from(*role)],
                ..source(id, bytes, *compressed)
            }).unwrap();
        }
        let (manifest, hash) = builder.build().unwrap();
        let json = manifest.encode_json(store.limits()).unwrap();
        let decoded = PackageManifest::decode_json(&json, store.limits()).unwrap();
        prop_assert_eq!(decoded.encode_json(store.limits()).unwrap(), json);
        prop_assert_eq!(&decoded, &manifest);
        prop_assert_eq!(PackageManifest::read(&store, hash).unwrap(), manifest);
    }
}

#[allow(clippy::unwrap_used, reason = "test fixture IDs must parse")]
fn source<'a>(id: &str, bytes: &'a [u8], already_compressed: bool) -> PackageAsset<'a> {
    PackageAsset {
        id: id.parse().unwrap(),
        kind: AssetKind::Raw,
        format: 1,
        role: Role::Both,
        bytes,
        already_compressed,
    }
}

#[allow(clippy::unwrap_used, reason = "test fixture builds must succeed")]
fn build(store: &BlobStore, name: &str, assets: &[(&str, &[u8], bool)]) -> (PackageManifest, BlobHash) {
    let mut builder = PackageBuilder::new(store, name.parse().unwrap(), "1.0.0".parse().unwrap());
    for (id, bytes, flag) in assets {
        builder.add_asset(source(id, bytes, *flag)).unwrap();
    }
    builder.build().unwrap()
}

/// One zstd frame with a window descriptor, a 4-byte content size and a single raw last block.
#[allow(clippy::unwrap_used, reason = "test fixture content fits in a block")]
fn raw_frame(content: &[u8], window_descriptor: u8) -> Vec<u8> {
    let size = u32::try_from(content.len()).unwrap();
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0x80, window_descriptor];
    frame.extend_from_slice(&size.to_le_bytes());
    frame.extend_from_slice(&((size << 3) | 1).to_le_bytes()[..3]);
    frame.extend_from_slice(content);
    frame
}

#[allow(clippy::unwrap_used, reason = "test fixture files must be readable")]
fn stored_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for dir in fs::read_dir(root.join("blobs")).unwrap() {
        for file in fs::read_dir(dir.unwrap().path()).unwrap() {
            let file = file.unwrap();
            files.insert(
                file.file_name().into_string().unwrap(),
                fs::read(file.path()).unwrap(),
            );
        }
    }
    files
}
