//! OPS-010 in process: `compose` writes `server-only.txt` beside `channels/`, without the cs-pack
//! binary (`tests/cli.rs` runs the same packages through the CLI).

use std::{fs, path::Path};

use cs_pack_core::{BlobHash, BlobStore, ClientVersions, Limits, PackageManifest, ReleaseIdentity};

use super::compose;
use crate::{
    layout::{PackageSpec, release_path},
    progress::Progress,
};

const RULES: &str = "[kinds]\nraw = [\"**\"]\n[roles]\nserver = [\"private/**\"]\nclient = [\"client/**\"]\n";

fn put(root: &Path, id: &str, bytes: impl AsRef<[u8]>) {
    let file = root.join(id);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

fn descriptor(root: &Path, name: &str, extra: &str) {
    put(
        root,
        "package.toml",
        format!("name = {name:?}\nversion = \"1.0.0\"\n{extra}"),
    );
}

fn release(out: &Path, number: u64, packages: &[&str]) {
    let store = BlobStore::new(out, Limits::default());
    let packages: Vec<PackageSpec> = packages.iter().map(|spec| spec.parse().unwrap()).collect();
    let version = "0.0.0".parse::<semver::Version>().unwrap();
    compose(
        &store,
        out,
        ReleaseIdentity {
            realm: "test-realm".parse().unwrap(),
            channel: "live".parse().unwrap(),
            release: number.try_into().unwrap(),
        },
        Some("2026-01-01T00:00:00Z"),
        &packages,
        ClientVersions {
            minimum: version.clone(),
            recommended: version,
        },
        &Progress::default(),
    )
    .unwrap();
}

#[test]
fn ops_010_release_lists_exactly_the_server_only_blobs_beside_channels() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let base = dir.path().join("base");
    let overlay = dir.path().join("overlay");
    descriptor(&base, "base", RULES);
    put(&base, "private/first.bin", "first secret");
    put(&base, "private/duplicate.bin", "first secret");
    put(&base, "private/second.bin", "second secret");
    put(&base, "client/client-only.bin", "client only");
    put(&base, "both-only.bin", "both only");
    put(&base, "client/shared.bin", "client shared");
    put(&base, "both-shared.bin", "both shared");
    let base_hash = crate::build_folder(&base, &out, Limits::default()).unwrap();
    let store = BlobStore::new(&out, Limits::default());
    let base_manifest = PackageManifest::read(&store, base_hash).unwrap();

    // Server assets whose bytes a client asset, a `both` asset or a package manifest also uses
    // are public blobs. A client asset hidden by an overlay still counts.
    descriptor(
        &overlay,
        "overlay",
        &format!("overlays = [\"base\"]\nremove = [\"client/shared.bin\"]\n{RULES}"),
    );
    put(&overlay, "private/shared-with-client.bin", "client shared");
    put(&overlay, "private/shared-with-both.bin", "both shared");
    put(
        &overlay,
        "private/shared-with-manifest.bin",
        base_manifest.encode_json(store.limits()).unwrap(),
    );
    crate::build_folder(&overlay, &out, Limits::default()).unwrap();
    release(&out, 1, &["base@1.0.0", "overlay@1.0.0"]);

    let channel = "live".parse().unwrap();
    assert!(release_path(&out, &channel).is_file());
    let exclusions = out.join("server-only.txt");
    assert_eq!(
        exclusions.parent(),
        release_path(&out, &channel).parent().unwrap().parent()
    );
    let mut expected =
        ["first secret", "second secret"].map(|text| BlobHash::digest(text.as_bytes()).to_string());
    expected.sort_unstable();
    assert_eq!(
        fs::read_to_string(&exclusions).unwrap(),
        expected.join("\n") + "\n"
    );
    // Every listed hash names a blob the server reads from the local output folder.
    for hash in &expected {
        assert!(store.blob_path(hash.parse().unwrap()).is_file(), "{hash}");
    }

    // A later release without server-only blobs replaces the list with an empty file.
    fs::remove_dir_all(base.join("private")).unwrap();
    crate::build_folder(&base, &out, Limits::default()).unwrap();
    release(&out, 2, &["base@1.0.0"]);
    assert_eq!(fs::read_to_string(&exclusions).unwrap(), "");
}

// OPS-030A: a release whose default language lacks `server.shutdown_countdown` or `report.new` (Q-1701) warns,
// naming the source file that would hold it. A definition passes, even one without its arguments, and a release
// without strings is not checked.
#[test]
fn ops_030a_release_warns_when_the_shutdown_countdown_string_is_missing() {
    let warnings = |strings: &[(&str, &str)]| {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let base = dir.path().join("base");
        if strings.is_empty() {
            descriptor(&base, "base", RULES);
            put(&base, "both-only.bin", "no strings");
        } else {
            descriptor(&base, "base", "");
            for (file, text) in strings {
                put(&base, file, text);
            }
        }
        crate::build_folder(&base, &out, Limits::default()).unwrap();
        release(&out, 1, &["base@1.0.0"]);
        let store = BlobStore::new(&out, Limits::default());
        let resolver = super::local_resolver(&out, &store, &"live".parse().unwrap()).unwrap();
        let (profile, _) =
            super::load_profile(&resolver, &cs_server_data::events::EventAssets::new()).unwrap();
        super::validate_strings(&resolver, &profile, &Progress::default()).unwrap()
    };
    let countdown = "strings/en/server.toml: missing string server.shutdown_countdown (OPS-030A): \
          the client shows [server.shutdown_countdown]";
    let report =
        "strings/en/report.toml: missing string report.new (OPS-030A): the client shows [report.new]";
    assert_eq!(
        warnings(&[("strings/en/server.toml", "server.motd = 'Welcome'")]),
        [countdown, report]
    );
    assert_eq!(
        warnings(&[
            (
                "strings/en/server.toml",
                "server.shutdown_countdown = 'The realm closes in {seconds} s.'"
            ),
            (
                "strings/en/report.toml",
                "report.new = '{reporter} reported {name}.'"
            ),
        ]),
        Vec::<String>::new()
    );
    assert_eq!(
        warnings(&[
            (
                "strings/en/server.toml",
                "server.shutdown_countdown = 'The realm closes soon.'"
            ),
            ("strings/en/report.toml", "report.new = 'A player was reported.'"),
        ]),
        Vec::<String>::new()
    );
    assert_eq!(
        warnings(&[(
            "strings/en/server.toml",
            "server.shutdown_countdown = 'The realm closes soon.'"
        )]),
        [report]
    );
    assert_eq!(warnings(&[]), Vec::<String>::new());
}
