use std::{fs, process::Command};

use cs_pack_core::{AssetKind, BlobStore, Limits, PackageManifest, Role};

#[test]
fn t_env_01_folder_infers_kind_and_both_role_and_preserves_source() {
    let folder = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let source = include_bytes!("../../cs-formats/fuzz/corpus/environment_parse/minimal.csenv");
    fs::write(
        folder.path().join("package.toml"),
        "name = 'environment-test'\nversion = '1.0.0'\n",
    )
    .unwrap();
    fs::write(folder.path().join("test.csenv"), source).unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_cs-pack"))
        .arg("build")
        .arg(folder.path())
        .arg("--out")
        .arg(output.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let store = BlobStore::new(output.path(), Limits::default());
    let manifest =
        fs::read_to_string(output.path().join("packages/environment-test/1.0.0.manifest")).unwrap();
    let manifest = PackageManifest::read(&store, manifest.trim().parse().unwrap()).unwrap();
    let [entry] = manifest.assets() else {
        panic!("expected one environment asset")
    };
    assert_eq!(entry.id.as_str(), "test.csenv");
    assert_eq!(entry.role, Role::Both);
    assert_eq!(entry.kind, AssetKind::Environment);
    assert_eq!(entry.format, 1);
    assert_eq!(store.read_asset(entry).unwrap(), source);
}

#[test]
fn t_env_01_cli_rejects_invalid_environment_with_file_and_key() {
    let valid = include_str!("../../cs-formats/fuzz/corpus/environment_parse/minimal.csenv");
    let cases = [
        ("unexpected", format!("unexpected = true\n{valid}")),
        (
            "weather.preset[1].role",
            format!("{valid}\n[[weather.preset]]\nid = 2\nrole = 'base'\n"),
        ),
        (
            "change[0].colour",
            format!("{valid}\n[[change]]\nat = 0\nkind = 'sky_colour'\nduration = 1\n"),
        ),
    ];
    for (key, source) in cases {
        let folder = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("package.toml"),
            "name = 'environment-test'\nversion = '1.0.0'\n",
        )
        .unwrap();
        fs::write(folder.path().join("invalid.csenv"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_cs-pack"))
            .arg("build")
            .arg(folder.path())
            .arg("--out")
            .arg(output.path())
            .output()
            .unwrap();
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("invalid.csenv") && error.contains(key), "{error}");
        assert!(
            !output
                .path()
                .join("packages/environment-test/1.0.0.manifest")
                .exists()
        );
    }
}
