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

fn compose_error(out: &Path, packages: &[&str], created: &str, limits: Limits) -> String {
    let store = BlobStore::new(out, limits);
    let packages: Vec<PackageSpec> = packages.iter().map(|spec| spec.parse().unwrap()).collect();
    let version = "0.0.0".parse::<semver::Version>().unwrap();
    compose(
        &store,
        out,
        ReleaseIdentity {
            realm: "test-realm".parse().unwrap(),
            channel: "live".parse().unwrap(),
            release: 1.try_into().unwrap(),
        },
        Some(created),
        &packages,
        ClientVersions {
            minimum: version.clone(),
            recommended: version,
        },
        &Progress::default(),
    )
    .unwrap_err()
    .to_string()
}

// SVD-011, SVD-022, TER-033 at release: the composed stack's server zones, event sets, tables and terrain are
// read back from the store and checked again, so an overlay that removes a target fails the release.
#[test]
fn svd_011_release_rechecks_server_zones_against_the_composed_stack() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let base = dir.path().join("base");
    crate::validate::zone_server::tests::dock(&base);
    crate::build_folder(&base, &out, Limits::default()).unwrap();
    release(&out, 1, &["base@1.0.0"]);
    let server_only = fs::read_to_string(out.join("server-only.txt")).unwrap();
    for (file, server) in [
        ("zones/dock.cszsrv", true),
        ("events/dock.csevt", true),
        ("zones/dock.cszone", false),
        ("terrain/dock.csterrain", false),
    ] {
        let hash = BlobHash::digest(&fs::read(base.join(file)).unwrap()).to_string();
        assert_eq!(server_only.lines().any(|line| line == hash), server, "{file}");
    }

    let overlay = dir.path().join("overlay");
    for (removed, expected) in [
        (
            "tables/npc_templates.cstbl\", \"tables/npc_combat.cstbl",
            "zones/dock.cszsrv: spawn[0].template: missing key 1 in tables/npc_templates.cstbl",
        ),
        (
            "terrain/dock.csterrain",
            "zones/dock.cszone: missing terrain terrain/dock.csterrain",
        ),
        (
            "events/dock.csevt",
            "zones/dock.cszsrv: events: missing asset events/dock.csevt",
        ),
        (
            "tables/zones.cstbl",
            "zones/dock.cszsrv: warp[0].to_zone: missing key 10 in tables/zones.cstbl",
        ),
    ] {
        descriptor(
            &overlay,
            "overlay",
            &format!("overlays = [\"base\"]\nremove = [\"{removed}\"]\n{RULES}"),
        );
        put(&overlay, "marker.bin", removed);
        crate::build_folder(&overlay, &out, Limits::default()).unwrap();
        let error = compose_error(
            &out,
            &["base@1.0.0", "overlay@1.0.0"],
            "2026-01-01T00:00:00Z",
            Limits::default(),
        );
        assert!(error.contains(expected), "{expected:?} not in {error}");
    }
}

// OPS-010: a release names at most the configured number of packages and a valid RFC 3339 time, and a local
// release file must declare the channel it is filed under.
#[test]
fn ops_010_release_refuses_bad_stacks_times_and_misfiled_channels() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let base = dir.path().join("base");
    descriptor(&base, "base", RULES);
    put(&base, "both.bin", "both");
    crate::build_folder(&base, &out, Limits::default()).unwrap();
    let limits = Limits {
        max_packages_per_release: 1,
        ..Limits::default()
    };
    let error = compose_error(
        &out,
        &["base@1.0.0", "base@1.0.0"],
        "2026-01-01T00:00:00Z",
        limits,
    );
    assert!(error.contains("packages per release"), "{error}");
    let error = compose_error(&out, &["base@1.0.0"], "yesterday", Limits::default());
    assert!(error.contains("--created"), "{error}");
    let error = compose_error(
        &out,
        &["missing@1.0.0"],
        "2026-01-01T00:00:00Z",
        Limits::default(),
    );
    assert!(error.contains("missing"), "{error}");
    let channel = "live".parse().unwrap();
    assert!(!release_path(&out, &channel).exists());

    release(&out, 1, &["base@1.0.0"]);
    let store = BlobStore::new(&out, Limits::default());
    let beta = "beta".parse().unwrap();
    fs::copy(release_path(&out, &channel), release_path(&out, &beta)).unwrap();
    let error = super::local_resolver(&out, &store, &beta)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.ends_with("manifest declares channel live, expected beta"),
        "{error}"
    );
    let resolver = super::local_resolver(&out, &store, &channel).unwrap();
    assert_eq!(resolver.read(&"both.bin".parse().unwrap()).unwrap(), b"both");
    // An explicit created time converts to UTC.
    let created = super::created(Some("2026-01-01T05:00:00+05:00")).unwrap();
    assert_eq!(created, time::macros::datetime!(2026-01-01 00:00:00 UTC));
    assert!(created.offset().is_utc());
}
