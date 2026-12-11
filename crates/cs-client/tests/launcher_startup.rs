//! Exercise the real client command line without a window, GPU or network.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::SystemTime,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_client::{capture::Content, settings::flags::SettingsOptions};
use cs_formats::{admitted::ADMITTED, strings};
use cs_pack_core::{
    AssetKind, BlobHash, BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder,
    ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, sign_release,
};
use cs_platform::paths::{Paths, Platform};
use cs_profile::PROFILE_API;
use semver::Version;
use serde_json::{Value, json};
use tempfile::TempDir;
use time::OffsetDateTime;

const REALM: &str = "test-realm";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OTHER_TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab";

struct Fixture {
    root: TempDir,
    cache: PathBuf,
    key: SecretKey,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("portable.toml"), "").unwrap();
        let settings = root.path().join("settings").join(REALM);
        let cache = root.path().join("cache").join(REALM);
        fs::create_dir_all(&settings).unwrap();
        fs::create_dir_all(cache.join("releases")).unwrap();
        let key = SecretKey::generate().unwrap();
        let trusted = key.public_key();
        let public_key = STANDARD.encode(trusted.as_bytes());
        fs::write(
            settings.join("realm.csrealm"),
            format!(
                "id = '{REALM}'\nname = 'Synthetic Realm'\ncontent_url = 'https://example.invalid/'\n\
                 content_keys = [{{ id = '{}', key = '{public_key}' }}]\n[login]\nhost = 'example.invalid'\nport = 12345\n",
                trusted.id()
            ),
        )
        .unwrap();
        Self { root, cache, key }
    }

    fn publish(&self, minimum: Version, format: u32, role: Role, unknown_kind: bool, bad_signature: bool) {
        self.publish_with(minimum, format, role, unknown_kind, bad_signature, None);
    }

    /// As [`Self::publish`], with `profile_manifest` as the release's profile manifest (`profile/profile.toml`).
    fn publish_with(
        &self,
        minimum: Version,
        format: u32,
        role: Role,
        unknown_kind: bool,
        bad_signature: bool,
        profile_manifest: Option<&[u8]>,
    ) {
        let store = BlobStore::new(&self.cache, Limits::default());
        let name = "synthetic-content".parse().unwrap();
        let version = Version::new(1, 0, 0);
        let mut package = PackageBuilder::new(&store, name, version);
        package
            .add_asset(PackageAsset {
                id: "sample.bin".parse().unwrap(),
                kind: AssetKind::Raw,
                format,
                role,
                bytes: b"synthetic asset",
                already_compressed: false,
            })
            .unwrap();
        let messages = [
            (
                "en",
                br#""front.startup.use_launcher" = "Use the launcher""#.as_slice(),
            ),
            (
                "fr",
                br#""front.startup.use_launcher" = "Utilisez le lanceur""#.as_slice(),
            ),
        ]
        .map(|(language, source)| {
            let table = strings::parse_source(language, "front", source).unwrap();
            (language, strings::write(&table).unwrap())
        });
        for (language, bytes) in &messages {
            package
                .add_asset(PackageAsset {
                    id: strings::asset_path(language, "front").unwrap().parse().unwrap(),
                    kind: AssetKind::Strings,
                    format: strings::FORMAT_VERSION,
                    role: Role::Both,
                    bytes,
                    already_compressed: false,
                })
                .unwrap();
        }
        if let Some(bytes) = profile_manifest {
            package
                .add_asset(PackageAsset {
                    id: cs_profile::MANIFEST_ID.parse().unwrap(),
                    kind: AssetKind::Profile,
                    format: 1,
                    role: Role::Both,
                    bytes,
                    already_compressed: false,
                })
                .unwrap();
        }
        let (manifest, mut manifest_hash) = package.build().unwrap();
        if unknown_kind {
            // PackageBuilder only emits known kinds. Publish a signed manifest that
            // models an asset from a newer engine with an unknown kind.
            let mut json: Value =
                serde_json::from_slice(&manifest.encode_json(store.limits()).unwrap()).unwrap();
            json["assets"][0]["kind"] = json!("future_kind");
            manifest_hash = store
                .write(&serde_json::to_vec(&json).unwrap(), false)
                .unwrap()
                .hash;
        }
        let release = ReleaseManifest::new(
            ReleaseIdentity {
                realm: REALM.parse().unwrap(),
                channel: Channel::default(),
                release: 1.try_into().unwrap(),
            },
            OffsetDateTime::UNIX_EPOCH,
            vec![ReleasePackage {
                name: manifest.name().clone(),
                version: manifest.version().clone(),
                manifest_hash,
            }],
            ClientVersions {
                minimum: minimum.clone(),
                recommended: minimum,
            },
        )
        .unwrap()
        .encode_zstd(store.limits())
        .unwrap();
        let other_key = SecretKey::generate().unwrap();
        let signer = if bad_signature { &other_key } else { &self.key };
        fs::write(self.cache.join("releases/live-1.release"), &release).unwrap();
        fs::write(
            self.cache.join("releases/live-1.release.sig"),
            sign_release(&release, &[signer]).unwrap(),
        )
        .unwrap();
        fs::write(self.cache.join("current"), "live 1\n").unwrap();
    }

    fn run(&self, token: Option<&str>) -> String {
        self.run_with(&[], token)
    }

    fn run_with(&self, flags: &[&str], token: Option<&str>) -> String {
        let mut client = Command::new(env!("CARGO_BIN_EXE_cs-client"));
        client
            .args(flags)
            .args(["--headless", "--realm", REALM, "--lang", "fr", "--portable"])
            .arg(self.root.path());
        if let Some(token) = token {
            client.args(["--launch-token", token]);
        }
        let Output {
            status,
            stdout,
            stderr,
        } = client.output().unwrap();
        assert!(stdout.is_empty());
        let output = String::from_utf8(stderr).unwrap();
        // GST-006 (Q-1709): a boot the start-up check stops with its box exits 3; one that reaches Login exits 0.
        let expected = if output.contains("headless startup box") {
            3
        } else {
            0
        };
        assert_eq!(status.code(), Some(expected), "{output}");
        assert!(!output.contains(TOKEN));
        assert!(!output.contains(OTHER_TOKEN));
        output
    }

    fn token_path(&self) -> PathBuf {
        self.cache.join("launch-token")
    }
}

fn current_version() -> Version {
    env!("CARGO_PKG_VERSION").parse().unwrap()
}

fn posted(output: &str, role: &str) {
    assert!(output.contains("headless startup box"), "{output}");
    assert!(output.contains(role), "{output}");
    assert!(!output.contains("headless startup reached login"), "{output}");
}

#[test]
fn t_ses_002_release_loaders_keep_the_digest_of_stored_bytes() {
    let fixture = Fixture::new();
    fixture.publish(current_version(), 1, Role::Client, false, false);
    let release = fixture.cache.join("releases/live-1.release");
    let digest = BlobHash::digest(&fs::read(&release).unwrap());
    let channels = fixture.cache.join("channels");
    let mounted_release = channels.join("live.release");
    fs::create_dir(&channels).unwrap();
    fs::copy(&release, &mounted_release).unwrap();

    let paths = Paths::resolve(&fixture.root.path().join("cs-client"), Platform::Linux, || {
        Err(std::io::Error::other("fixture uses portable paths"))
    })
    .unwrap();
    let (options, _) = SettingsOptions::extract(&["--realm".into(), REALM.into()]).unwrap();
    let mut installed = options.prepare_for_launch(&paths, None, SystemTime::now).unwrap();
    installed.load_content().unwrap();
    let mounted = Content::open(&mounted_release).unwrap();
    fs::remove_file(release).unwrap();
    fs::remove_file(mounted_release).unwrap();

    for source in [installed.source, mounted] {
        assert_eq!(source.release_number(), 1);
        assert_eq!(&source.release_hash(), digest.as_bytes());
    }
}

#[test]
fn t_lch_05_release_build_requires_the_launchers_token() {
    let fixture = Fixture::new();
    let path = fixture.token_path();
    fixture.publish(current_version(), 1, Role::Client, false, false);
    // ENG-080: a developer build without developer mode checks the token as a release build does.
    posted(&fixture.run(Some(TOKEN)), "startup.use_launcher");
    assert!(!path.exists());

    fs::write(&path, TOKEN).unwrap();
    let no_arg = fixture.run(None);
    posted(&no_arg, "startup.use_launcher");
    assert!(no_arg.contains("Utilisez le lanceur"), "{no_arg}");
    posted(&fixture.run(Some(OTHER_TOKEN)), "startup.use_launcher");
    posted(&fixture.run(Some("bad-token")), "startup.use_launcher");
    assert!(
        fixture
            .run(Some(TOKEN))
            .contains("headless startup reached login")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), TOKEN);

    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    posted(&fixture.run(Some(TOKEN)), "startup.use_launcher");
    assert_eq!(fs::read_to_string(&path).unwrap(), TOKEN);
    assert!(!fixture.cache.join("history.json").exists());
}

#[test]
fn lch_033_accepts_signed_content_and_checks_only_client_facing_formats() {
    let fixture = Fixture::new();
    fixture.publish(current_version(), u32::MAX, Role::Server, false, false);
    fs::write(fixture.token_path(), TOKEN).unwrap();
    assert!(
        fixture
            .run(Some(TOKEN))
            .contains("headless startup reached login")
    );
}

#[test]
fn lch_033_rejects_bad_signature_old_build_unknown_kind_new_format_and_bad_marker() {
    let fixture = Fixture::new();
    fs::write(fixture.token_path(), TOKEN).unwrap();
    posted(&fixture.run(Some(TOKEN)), "startup.outdated");

    for (minimum, format, role, unknown_kind, bad_signature) in [
        (current_version(), 1, Role::Client, false, true),
        (
            Version::new(current_version().major + 1, 0, 0),
            1,
            Role::Client,
            false,
            false,
        ),
        (current_version(), 1, Role::Both, true, false),
        (current_version(), u32::MAX, Role::Client, false, false),
        (current_version(), u32::MAX, Role::Both, false, false),
    ] {
        fixture.publish(minimum, format, role, unknown_kind, bad_signature);
        posted(&fixture.run(Some(TOKEN)), "startup.outdated");
    }

    fixture.publish(current_version(), 1, Role::Client, false, false);
    fs::write(fixture.cache.join("current"), "live 2\n").unwrap();
    fs::copy(
        fixture.cache.join("releases/live-1.release"),
        fixture.cache.join("releases/live-2.release"),
    )
    .unwrap();
    fs::copy(
        fixture.cache.join("releases/live-1.release.sig"),
        fixture.cache.join("releases/live-2.release.sig"),
    )
    .unwrap();
    posted(&fixture.run(None), "startup.outdated"); // build and content fail before token verification
}

/// ENG-081: developer mode, from `--dev` or a flag that implies it, skips the launch-token and
/// build-and-content checks.
#[test]
#[cfg(feature = "dev")]
fn t_eng_12_developer_mode_starts_without_token_or_content_checks() {
    let fixture = Fixture::new();
    // Signed by another key: the build-and-content check would fail.
    fixture.publish(current_version(), 1, Role::Client, false, true);
    assert!(
        fixture
            .run_with(&["--dev"], None)
            .contains("headless startup reached login")
    );
    posted(&fixture.run(None), "startup.outdated");
    fixture.publish(current_version(), 1, Role::Client, false, false);
    assert!(
        fixture
            .run_with(&["--fixed-dt", "0.05"], None)
            .contains("headless startup reached login")
    );
    posted(&fixture.run(None), "startup.use_launcher");
}

/// ENG-081, ENG-122: `--stats-file` implies developer mode, so a developer build starts without the launch token and
/// creates the file with its header; a release build refuses the flag with exit code 2 and creates nothing.
#[test]
fn eng_122_stats_file_implies_developer_mode_and_a_release_build_refuses_it() {
    let fixture = Fixture::new();
    fixture.publish(current_version(), 1, Role::Client, false, false);
    let stats = fixture.root.path().join("stats.csv");
    if cfg!(feature = "dev") {
        let output = fixture.run_with(&["--stats-file", stats.to_str().unwrap()], None);
        assert!(output.contains("headless startup reached login"), "{output}");
        let text = fs::read_to_string(&stats).unwrap();
        assert_eq!(
            text.lines().next(),
            Some(cs_client::stats::file::header().as_str())
        );
    } else {
        let output = Command::new(env!("CARGO_BIN_EXE_cs-client"))
            .args(["--headless", "--stats-file"])
            .arg(&stats)
            .args(["--realm", REALM, "--portable"])
            .arg(fixture.root.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("--stats-file"));
        assert!(!stats.exists());
    }
}

#[test]
fn pkg_062_formats_prints_the_admitted_table_without_starting_the_client() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cs-client"))
        .args(["--formats", "--portable"])
        .arg(root.path().join("no-portable-marker"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert!(output.stderr.is_empty());
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["format"], 1);
    assert_eq!(document["profile_api"], PROFILE_API.to_string());
    let kinds = document["kinds"].as_object().unwrap();
    assert_eq!(kinds.len(), ADMITTED.len());
    for entry in ADMITTED {
        assert_eq!(kinds[entry.kind], json!([entry.oldest, entry.current]));
    }
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
}

/// ENG-130's steps in the order `output` logs them (`start-up step` lines, at debug level).
fn start_up_steps(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter(|line| line.contains("start-up step"))
        .map(|line| {
            let (_, step) = line.split_once("step=").unwrap();
            step.split_whitespace().next().unwrap().trim_matches('"')
        })
        .collect()
}

/// ENG-130: the headless client reads the flags and configuration, starts logging, installs the crash handler, checks
/// developer mode, reads the realm's settings file, starts the threads, then builds the start-up loading context. It
/// opens no window, GPU device or audio output.
#[test]
fn eng_130_the_headless_client_starts_up_in_order() {
    let fixture = Fixture::new();
    fixture.publish(current_version(), 1, Role::Client, false, false);
    fs::write(fixture.token_path(), TOKEN).unwrap();
    let output = fixture.run_with(&["--set", "log.level=debug"], Some(TOKEN));
    assert!(output.contains("headless startup reached login"), "{output}");
    assert_eq!(
        start_up_steps(&output),
        [
            "configuration",
            "logging",
            "crash_handler",
            "developer_mode",
            "settings",
            "threads",
            "loading_context",
        ],
        "{output}"
    );
    // ENG-081: the log's first line, which says whether developer mode is on, comes before the steps.
    let session = output.find("session started").unwrap();
    assert!(session < output.find("start-up step").unwrap(), "{output}");
}

/// ENG-081, ENG-130: a release build refuses a developer-only flag after logging and the crash handler start, so the
/// refusal reaches the log as well as standard error, and the client stops before the settings file and exits 2.
#[test]
#[cfg(not(feature = "dev"))]
fn eng_081_130_a_release_build_logs_its_refusal_of_a_developer_flag() {
    let fixture = Fixture::new();
    fixture.publish(current_version(), 1, Role::Client, false, false);
    let output = Command::new(env!("CARGO_BIN_EXE_cs-client"))
        .args([
            "--headless",
            "--dev",
            "--set",
            "log.level=debug",
            "--realm",
            REALM,
            "--portable",
        ])
        .arg(fixture.root.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--dev requires a developer build"), "{stderr}");
    assert_eq!(
        start_up_steps(&stderr),
        ["configuration", "logging", "crash_handler"],
        "{stderr}"
    );
    let logs = fixture.root.path().join("logs");
    let log = fs::read_dir(&logs)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .find(|text| text.contains("session started"))
        .unwrap();
    assert!(log.contains("--dev requires a developer build"), "{log}");
    assert!(log.contains("developer=false"), "{log}");
}

/// GST-020, ENG-130 (Q-1627): the release opens in the start-up loading context, after the threads, not with the
/// settings before the window; a release whose content is corrupt (here its profile manifest) still posts GST-020's
/// `startup.invalid_data` box on the start-up screen.
#[test]
fn gst_020_eng_130_a_corrupt_release_still_posts_invalid_data_from_the_loading_context() {
    let fixture = Fixture::new();
    fixture.publish_with(
        current_version(),
        1,
        Role::Client,
        false,
        false,
        Some(b"not a profile manifest ["),
    );
    fs::write(fixture.token_path(), TOKEN).unwrap();
    let output = fixture.run_with(&["--set", "log.level=debug"], Some(TOKEN));
    posted(&output, "startup.invalid_data");
    let line = |found: &dyn Fn(&str) -> bool| output.lines().position(found).unwrap();
    let settings = line(&|line| line.contains("start-up step") && line.contains("settings"));
    let threads = line(&|line| line.contains("start-up step") && line.contains("threads"));
    let opened = line(&|line| line.contains("content release loaded"));
    let loading = line(&|line| line.contains("start-up step") && line.contains("loading_context"));
    assert!(settings < threads, "{output}");
    assert!(
        threads < opened,
        "the release opened before the loading context:\n{output}"
    );
    assert!(opened < loading, "{output}");
}

/// PLAT-063, ENG-130 (Q-1628): a configuration error stops start-up at step 1, with exit code 3 and the native
/// message box, before the developer-mode check: a release build given `--dev` and an out-of-range configuration key
/// exits 3, not 2. The box is the desktop's dialog tool, here a stand-in on `PATH` that records its arguments.
#[test]
#[cfg(target_os = "linux")]
fn plat_063_eng_130_a_bad_configuration_exits_3_with_the_box_before_the_developer_check() {
    use std::os::unix::fs::PermissionsExt as _;

    let fixture = Fixture::new();
    fixture.publish(current_version(), 1, Role::Client, false, false);
    let tools = tempfile::tempdir().unwrap();
    let shown = tools.path().join("shown.txt");
    let dialog = tools.path().join("zenity");
    fs::write(&dialog, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CS_TEST_BOX\"\n").unwrap();
    fs::set_permissions(&dialog, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(tools.path().to_owned()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cs-client"))
        .args([
            "--dev",
            "--set",
            "engine.max_step=5",
            "--realm",
            REALM,
            "--portable",
        ])
        .arg(fixture.root.path())
        .env("PATH", path)
        .env("DISPLAY", ":synthetic")
        .env_remove("WAYLAND_DISPLAY")
        .env("CS_TEST_BOX", &shown)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("engine.max_step"), "{stderr}");
    assert!(!stderr.contains("requires a developer build"), "{stderr}");
    let shown = fs::read_to_string(&shown).unwrap();
    assert!(shown.lines().any(|line| line == "--error"), "{shown}");
    assert!(shown.contains("engine.max_step"), "{shown}");
}
