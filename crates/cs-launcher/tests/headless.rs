#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Realm, settings and cache-layout work in process, with a realm-fetch
//! double (TST-007). Tests that start a launcher or test process are in
//! `headless_process.rs`.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_launcher::files::LauncherFiles;
use cs_launcher::instance::{OpenRequest, PrimaryInstance, Start, start};
use cs_launcher::realms::{
    DefaultRealm, FetchRequest, FetchResponse, HttpClient, Launcher, RealmInput, RealmOperationError,
    Refresh, parse_realm, realm_link_url,
};
use cs_launcher::settings::{
    MAX_SETTINGS_BYTES, OnPlay, Settings, SettingsDocument, SettingsReset, WarningKind,
};
use cs_pack_core::realm::BuildHost;
use cs_pack_core::{BlobHash, MAX_REALM_FILE_BYTES, RealmId, SecretKey, TrustedKey, sign_release};
use cs_platform::paths::{BaseFolders, Paths, Platform};
use tempfile::TempDir;
use time::macros::datetime;
use url::Url;

fn files(root: &Path) -> LauncherFiles {
    let paths = Paths::resolve(&root.join("install/cs-launcher"), Platform::Linux, || {
        Ok(BaseFolders {
            config: root.join("config"),
            cache: root.join("cache"),
            state: root.join("state"),
            pictures: root.join("pictures"),
        })
    })
    .unwrap();
    LauncherFiles::new(paths)
}

fn primary(files: LauncherFiles) -> PrimaryInstance {
    match start(files, &OpenRequest::Focus).unwrap() {
        Start::Primary {
            instance,
            initial: Some(OpenRequest::Focus),
        } => instance,
        other => panic!("unexpected startup: {other:?}"),
    }
}

#[derive(Default)]
struct HttpDouble {
    responses: VecDeque<(String, io::Result<FetchResponse>)>,
    requests: Vec<String>,
}

impl HttpDouble {
    fn answer(&mut self, url: &str, response: FetchResponse) {
        self.responses.push_back((url.into(), Ok(response)));
    }

    fn body(&mut self, url: &str, body: &[u8]) {
        self.answer(url, FetchResponse::Body(body.to_vec()));
    }

    fn fail(&mut self, url: &str, error: io::Error) {
        self.responses.push_back((url.into(), Err(error)));
    }
}

impl HttpClient for HttpDouble {
    fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
        assert_eq!(request.max_bytes, 64 * 1024);
        assert_eq!(request.connect_timeout, Duration::from_secs(10));
        assert_eq!(request.idle_timeout, Duration::from_secs(30));
        assert_eq!(request.url.scheme(), "https");
        let (expected, response) = self.responses.pop_front().unwrap();
        assert_eq!(request.url.as_str(), expected);
        self.requests.push(expected);
        response
    }
}

fn keys_toml(keys: &[&TrustedKey]) -> String {
    keys.iter()
        .map(|key| {
            format!(
                r#"{{ id = "{}", key = "{}" }}"#,
                key.id(),
                STANDARD.encode(key.as_bytes())
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn realm(id: &str, name: &str, content: &[&TrustedKey], build: &[&TrustedKey]) -> Vec<u8> {
    let content = keys_toml(content);
    let build = keys_toml(build);
    format!(
        r#"
id = "{id}"
name = "{name}"
content_url = "https://content.example.test/"
content_keys = [{content}]
build_url = "https://builds.example.test/"
build_keys = [{build}]
tls_pins = ["{}"]

[login]
host = "login.example.test"
port = 15100
"#,
        STANDARD.encode([0x14; 32])
    )
    .into_bytes()
}

const SOURCE: &str = "https://operator.example.test/realm.csrealm";

fn accept_url(launcher: &mut Launcher<'_>, http: &mut HttpDouble, source: &str, bytes: &[u8]) -> RealmId {
    http.body(source, bytes);
    let proposal = launcher.propose_realm(RealmInput::Url(source), http).unwrap();
    let id = proposal.id().clone();
    launcher.accept_realm(proposal).unwrap();
    id
}

#[test]
fn adds_by_file_link_and_url_after_confirmation() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let keys = [&key];
    let mut http = HttpDouble::default();
    let import = temp.path().join("disk.csrealm");
    fs::write(&import, realm("disk-realm", "Disk Realm", &keys, &keys)).unwrap();

    let file = launcher
        .propose_realm(RealmInput::File(&import), &mut http)
        .unwrap();
    assert_eq!(file.string_id(), "launcher.realm.add");
    assert_eq!(file.proposed().name, "Disk Realm");
    assert_eq!(
        file.proposed().content_host.as_str(),
        "https://content.example.test/"
    );
    assert_eq!(file.proposed().content_fingerprints, [key.id().clone()]);
    assert_eq!(
        file.proposed().build_host.as_str(),
        "https://builds.example.test/"
    );
    assert_eq!(file.proposed().build_fingerprints, [key.id().clone()]);
    assert!(!files.accepted_realm(file.id()).unwrap().exists());
    assert!(launcher.realms().is_empty());
    launcher.accept_realm(file).unwrap();

    let link_url = "https://operator.example.test:8443/groups/first%20realm.csrealm";
    http.body(link_url, &realm("link-realm", "Link Realm", &keys, &keys));
    let link = launcher
        .propose_realm(
            RealmInput::Link("csrealm://operator.example.test:8443/groups/first%20realm?ignored=1#part"),
            &mut http,
        )
        .unwrap();
    launcher.accept_realm(link).unwrap();

    accept_url(
        &mut launcher,
        &mut http,
        SOURCE,
        &realm("url-realm", "URL Realm", &keys, &keys),
    );
    drop(launcher);
    let launcher = Launcher::open(&mut instance, false).unwrap();
    let realms = launcher.realms();
    assert_eq!(
        realms.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        ["disk-realm", "link-realm", "url-realm"]
    );
    assert_eq!(realms[0].source, None);
    assert_eq!(realms[1].source.as_ref().unwrap().as_str(), link_url);
    assert_eq!(realms[2].source.as_ref().unwrap().as_str(), SOURCE);
    assert_eq!(
        launcher.accepted_realm(&realms[2].id).unwrap().tls_pins(),
        &[[0x14; 32]]
    );
}

#[test]
fn replacement_of_every_content_key_asks_again() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let old = SecretKey::generate().unwrap().public_key();
    let new = SecretKey::generate().unwrap().public_key();
    let accepted = realm("my-realm", "Original", &[&old], &[&old]);
    let changed = realm("my-realm", "Replacement", &[&new], &[&old]);
    let mut http = HttpDouble::default();
    let id = accept_url(&mut launcher, &mut http, SOURCE, &accepted);
    launcher.rename(&id, "My local name".into()).unwrap();

    let path = temp.path().join("replacement.csrealm");
    fs::write(&path, &changed).unwrap();
    let proposal = launcher
        .propose_realm(RealmInput::File(&path), &mut http)
        .unwrap();
    assert!(proposal.replaces_content_keys());
    assert!(!proposal.changes_build_trust());
    assert_eq!(
        proposal.previous().unwrap().content_fingerprints,
        [old.id().clone()]
    );
    drop(proposal);
    assert_eq!(launcher.accepted_realm(&id).unwrap().name(), "Original");

    http.body(SOURCE, &changed);
    let (_, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    let Refresh::Confirm(proposal) = result.unwrap() else {
        panic!("expected confirmation")
    };
    assert!(proposal.replaces_content_keys());
    launcher.accept_realm(*proposal).unwrap();
    assert_eq!(launcher.realms()[0].label, "My local name");
    assert_eq!(launcher.accepted_realm(&id).unwrap().content_keys(), &[new]);
}

#[test]
fn refuses_invalid_public_keys_and_bounds_realm_input() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let valid = realm("my-realm", "Original", &[&key], &[&key]);
    let invalid = str::from_utf8(&valid)
        .unwrap()
        .replace(&STANDARD.encode(key.as_bytes()), "bad!");
    let mut http = HttpDouble::default();
    http.body(SOURCE, invalid.as_bytes());
    let error = launcher
        .propose_realm(RealmInput::Url(SOURCE), &mut http)
        .unwrap_err();
    assert_eq!(error.string_id(), "launcher.realm.invalid_key");
    assert!(launcher.realms().is_empty());
    assert!(parse_realm(&vec![b' '; MAX_REALM_FILE_BYTES + 1], false).is_err());
    let truncated = valid.strip_suffix(b"15100\n").unwrap();
    assert!(parse_realm(truncated, false).is_err());
    assert!(parse_realm(&[0xff], false).is_err());
}

#[test]
fn t_lch_01_realm_without_a_build_host_requires_a_launcher_default() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let explicit = realm("my-realm", "Original", &[&key], &[&key]);
    let no_build = without_build_host(&explicit);
    let path = temp.path().join("realm.csrealm");
    let mut http = HttpDouble::default();
    fs::write(&path, &no_build).unwrap();
    let proposal = launcher.propose_realm(RealmInput::File(&path), &mut http);
    if let (Some(url), Some(keys)) = (option_env!("CS_BUILD_URL"), option_env!("CS_BUILD_KEYS")) {
        let default = BuildHost::from_toml(url, keys, false).unwrap();
        assert!(!default.keys().is_empty());
        let details = proposal.unwrap().proposed();
        assert_eq!(&details.build_host, default.url());
        assert_eq!(
            details.build_fingerprints,
            default
                .keys()
                .iter()
                .map(|key| key.id().clone())
                .collect::<Vec<_>>()
        );
    } else {
        let error = proposal.unwrap_err();
        assert!(matches!(error, RealmOperationError::MissingBuildHost));
        assert!(error.to_string().contains("build_url"));
    }
    assert!(launcher.realms().is_empty());
    fs::write(&path, &explicit).unwrap();
    let explicit = launcher
        .propose_realm(RealmInput::File(&path), &mut http)
        .unwrap();
    assert_eq!(
        explicit.proposed().build_host.as_str(),
        "https://builds.example.test/"
    );
    assert_eq!(explicit.proposed().build_fingerprints, [key.id().clone()]);
    assert!(http.requests.is_empty());
}

fn without_build_host(realm: &[u8]) -> String {
    str::from_utf8(realm)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("build_"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn refresh_compares_effective_build_trust_when_adding_or_removing_the_pair() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let content = SecretKey::generate().unwrap().public_key();
    let default = SecretKey::generate().unwrap().public_key();
    let explicit = SecretKey::generate().unwrap();
    let host = "https://builds.example.test/";
    let default_build_host =
        BuildHost::from_toml(host, &format!("[{}]", keys_toml(&[&default])), false).unwrap();
    let mut launcher =
        Launcher::open_with_build_host(&mut instance, false, Some(default_build_host)).unwrap();
    let same_host_and_keys = realm("my-realm", "Original", &[&content], &[&default]);
    let omitted = without_build_host(&same_host_and_keys);
    let explicit_host = realm("my-realm", "Changed", &[&content], &[&explicit.public_key()]);
    let mut http = HttpDouble::default();
    let id = accept_url(&mut launcher, &mut http, SOURCE, omitted.as_bytes());

    http.body(SOURCE, &same_host_and_keys);
    let (_, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    assert!(matches!(result, Ok(Refresh::Updated)));

    http.body(SOURCE, &explicit_host);
    let (_, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    let Refresh::Confirm(proposal) = result.unwrap() else {
        panic!("expected confirmation for the explicit build key change");
    };
    launcher.accept_realm(*proposal).unwrap();

    http.body(SOURCE, omitted.as_bytes());
    let (_, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    let Refresh::Confirm(proposal) = result.unwrap() else {
        panic!("expected confirmation for the return to the built-in signing key");
    };
    assert!(proposal.changes_build_trust());
    assert!(!proposal.replaces_content_keys());
    assert_eq!(proposal.proposed().build_fingerprints, [default.id().clone()]);
    assert_eq!(
        proposal.previous().unwrap().build_fingerprints,
        [explicit.public_key().id().clone()]
    );
    launcher.accept_realm(*proposal).unwrap();
    assert!(launcher.accepted_realm(&id).unwrap().build_url().is_none());

    let release = b"exact stored build release bytes";
    let old_signature = sign_release(release, &[&explicit]).unwrap();
    assert!(matches!(
        launcher.verify_cached_build_signatures(&id, &Url::parse(host).unwrap(), release, &old_signature),
        Err(RealmOperationError::BuildSignature(_))
    ));
}

#[test]
fn refresh_with_a_different_id_keeps_accepted_file() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let keys = [&key];
    let original = realm("old-realm", "Original", &keys, &keys);
    let mut http = HttpDouble::default();
    let id = accept_url(&mut launcher, &mut http, SOURCE, &original);

    http.body(SOURCE, &realm("new-realm", "Different", &keys, &keys));
    let (refreshed, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    assert_eq!(refreshed, id);
    assert!(matches!(result, Err(RealmOperationError::DifferentId { .. })));
    assert_eq!(
        fs::read(launcher.files().accepted_realm(&id).unwrap()).unwrap(),
        original
    );
    assert_eq!(launcher.realms().len(), 1);
}

#[test]
fn refresh_requires_build_key_confirmation_and_rechecks_cached_signatures() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let old = SecretKey::generate().unwrap();
    let new = SecretKey::generate().unwrap();
    let content = SecretKey::generate().unwrap().public_key();
    let accepted = realm("my-realm", "Original", &[&content], &[&old.public_key()]);
    let changed = realm("my-realm", "Original", &[&content], &[&new.public_key()]);
    let mut http = HttpDouble::default();
    let id = accept_url(&mut launcher, &mut http, SOURCE, &accepted);
    let build_host = Url::parse("https://builds.example.test/").unwrap();
    let release = b"exact stored build release bytes";
    let old_signature = sign_release(release, &[&old]).unwrap();
    let dual_signature = sign_release(release, &[&old, &new]).unwrap();

    let verify = |launcher: &Launcher<'_>, signatures: &[u8]| {
        launcher.verify_cached_build_signatures(&id, &build_host, release, signatures)
    };
    assert!(verify(&launcher, &old_signature).is_ok());
    http.body(SOURCE, &changed);
    let (_, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    let Refresh::Confirm(proposal) = result.unwrap() else {
        panic!("expected confirmation")
    };
    assert!(proposal.changes_build_trust());
    assert!(!proposal.replaces_content_keys());
    assert_eq!(
        proposal.previous().unwrap().build_fingerprints,
        [old.public_key().id().clone()]
    );
    assert_eq!(
        proposal.proposed().build_fingerprints,
        [new.public_key().id().clone()]
    );
    assert_eq!(http.requests, [SOURCE, SOURCE]);
    assert!(http.responses.is_empty());
    assert!(verify(&launcher, &old_signature).is_ok());

    launcher.accept_realm(*proposal).unwrap();
    assert!(matches!(
        verify(&launcher, &old_signature),
        Err(RealmOperationError::BuildSignature(_))
    ));
    assert!(verify(&launcher, &dual_signature).is_ok());
}

#[test]
fn refresh_with_overlapping_content_keys_and_same_build_key_set_is_silent() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let first = SecretKey::generate().unwrap().public_key();
    let second = SecretKey::generate().unwrap().public_key();
    let mut http = HttpDouble::default();
    let id = accept_url(
        &mut launcher,
        &mut http,
        SOURCE,
        &realm("my-realm", "Original", &[&first], &[&first, &second]),
    );
    http.body(
        SOURCE,
        &realm("my-realm", "Updated", &[&second, &first], &[&second, &first]),
    );
    let (_, result) = launcher.refresh_at_start(&mut http).pop().unwrap();
    assert!(matches!(result, Ok(Refresh::Updated)));
    assert_eq!(launcher.realms()[0].label, "Original");
    assert_eq!(launcher.accepted_realm(&id).unwrap().name(), "Updated");
}

#[test]
fn bounds_https_redirects_and_rejects_invalid_links() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let launcher = Launcher::open(&mut instance, false).unwrap();
    let mut http = HttpDouble::default();
    for invalid in [
        "csrealm:///missing",
        "csrealm://example.test/",
        "csrealm://example.test/a//b",
        "csrealm://user@example.test/a",
    ] {
        assert!(realm_link_url(invalid).is_err(), "{invalid}");
    }
    assert!(matches!(
        launcher.propose_realm(RealmInput::Url("http://localhost/realm.csrealm"), &mut http),
        Err(RealmOperationError::InvalidUrl)
    ));
    http.answer(SOURCE, FetchResponse::Redirect("http://example.test/x".into()));
    assert!(matches!(
        launcher.propose_realm(RealmInput::Url(SOURCE), &mut http),
        Err(RealmOperationError::InvalidUrl)
    ));
    for _ in 0..=5 {
        http.answer(SOURCE, FetchResponse::Redirect("/realm.csrealm#loop".into()));
    }
    assert!(matches!(
        launcher.propose_realm(RealmInput::Url(SOURCE), &mut http),
        Err(RealmOperationError::RedirectLimit)
    ));
    let key = SecretKey::generate().unwrap().public_key();
    for _ in 0..4 {
        http.answer(SOURCE, FetchResponse::Redirect("/realm.csrealm".into()));
    }
    http.answer(SOURCE, FetchResponse::Redirect("/target.csrealm".into()));
    http.body(
        "https://operator.example.test/target.csrealm",
        &realm("my-realm", "Original", &[&key], &[&key]),
    );
    assert!(launcher.propose_realm(RealmInput::Url(SOURCE), &mut http).is_ok());
    assert!(http.responses.is_empty());
}

#[test]
fn realm_order_and_removal_persist_and_keep_other_caches() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let mut http = HttpDouble::default();
    let alpha = accept_url(
        &mut launcher,
        &mut http,
        SOURCE,
        &realm("alpha", "Alpha", &[&key], &[&key]),
    );
    let bravo = accept_url(
        &mut launcher,
        &mut http,
        SOURCE,
        &realm("bravo", "Bravo", &[&key], &[&key]),
    );
    launcher.reorder(&bravo, 0).unwrap();
    launcher.rename(&bravo, "My Bravo".into()).unwrap();
    let alpha_cache = files.realm_cache(&alpha).unwrap();
    let bravo_cache = files.realm_cache(&bravo).unwrap();
    for path in [alpha_cache.root(), bravo_cache.root(), &files.builds()] {
        fs::create_dir_all(path).unwrap();
    }
    let removal = launcher.propose_removal(&alpha).unwrap();
    launcher.set_client_running(&alpha, true).unwrap();
    assert!(matches!(
        launcher.accept_removal(removal),
        Err(RealmOperationError::Running(_))
    ));
    launcher.set_client_running(&alpha, false).unwrap();
    let removal = launcher.propose_removal(&alpha).unwrap();
    assert!(alpha_cache.root().exists());
    launcher.accept_removal(removal).unwrap();
    assert!(!alpha_cache.root().exists());
    assert!(bravo_cache.root().exists());
    assert!(files.builds().exists());
    drop(launcher);
    let launcher = Launcher::open(&mut instance, false).unwrap();
    assert_eq!(
        launcher
            .realms()
            .iter()
            .map(|row| row.label.as_str())
            .collect::<Vec<_>>(),
        ["My Bravo"]
    );
}

#[test]
fn stale_confirmation_cannot_replace_newly_accepted_trust() {
    let temp = TempDir::new().unwrap();
    let mut instance = primary(files(temp.path()));
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let keys = [&key];
    let mut http = HttpDouble::default();
    http.body(SOURCE, &realm("my-realm", "First", &keys, &keys));
    let proposal = launcher
        .propose_realm(RealmInput::Url(SOURCE), &mut http)
        .unwrap();
    let id = accept_url(
        &mut launcher,
        &mut http,
        SOURCE,
        &realm("my-realm", "Second", &keys, &keys),
    );
    assert!(matches!(
        launcher.accept_realm(proposal),
        Err(RealmOperationError::Stale(_))
    ));
    assert_eq!(launcher.accepted_realm(&id).unwrap().name(), "Second");
}

#[test]
fn per_realm_cache_uses_package_blobs_and_an_atomic_current_marker() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let id: RealmId = "alpha".parse().unwrap();
    let cache = files.realm_cache(&id).unwrap();
    let hash = BlobHash::digest(b"example");
    let release_no = NonZeroU64::new(42).unwrap();
    let channel = "live".parse().unwrap();
    let cache_root = temp.path().join("cache/crescentsiege/alpha");
    assert_eq!(cache.root(), cache_root);
    let hex = hash.to_string();
    let blob = cache_root.join("blobs").join(&hex[..2]).join(hex);
    assert_eq!(cache.blob(hash), blob);
    assert_eq!(cache.blob_part(hash), blob.with_extension("part"));
    assert_eq!(cache.package_manifest(hash), blob);
    let release = cache.release(&channel, release_no).unwrap();
    assert_eq!(release.manifest, cache_root.join("releases/live-42.release"));
    assert_eq!(release.signature, cache_root.join("releases/live-42.release.sig"));
    assert_eq!(cache.history(), cache_root.join("history.json"));
    assert_eq!(cache.launch_token(), cache_root.join("launch-token"));
    cache.write_current(&channel, release_no).unwrap();
    assert_eq!(fs::read_to_string(cache.current()).unwrap(), "live 42\n");
    assert_eq!(
        files.log(datetime!(2026-12-03 12:34:56 -05:00), NonZeroUsize::MIN),
        temp.path()
            .join("state/crescentsiege/logs/launcher-20261203-123456.log")
    );
    assert!(!temp.path().join("install").exists());
}

#[test]
fn lenient_settings_clamp_default_warn_and_preserve_unknown_keys() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    fs::write(
        files.settings(),
        r#"
format = 1
language = "DE"
bandwidth_kib = 9999999
connections = "many"
on_play = "close"
future = "keep me"

[download]
tries = 0
retry_s = 0.125
max_asset_bytes = 300
other = false
"#,
    )
    .unwrap();
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    assert_eq!(
        launcher.settings(),
        &Settings {
            language: "".into(),
            bandwidth_kib: 1_000_000,
            connections: 8,
            on_play: OnPlay::Close,
            download_tries: 1,
            download_retry_s: 0.5,
            limits: cs_pack_core::Limits {
                max_asset_size: 300,
                ..cs_pack_core::Limits::default()
            },
        }
    );
    let (warnings, reset) = launcher.take_settings_notices();
    assert!(reset.is_none());
    for (key, kind) in [
        ("language", WarningKind::Invalid),
        ("bandwidth_kib", WarningKind::Clamped),
        ("connections", WarningKind::Invalid),
        ("download.tries", WarningKind::Clamped),
        ("download.retry_s", WarningKind::Clamped),
        ("future", WarningKind::Unknown),
        ("download.other", WarningKind::Unknown),
    ] {
        assert!(
            warnings
                .iter()
                .any(|warning| warning.key == key && warning.kind == kind),
            "{key}"
        );
    }
    assert_eq!(warnings.len(), 7);
    assert_eq!(launcher.take_settings_notices(), (Vec::new(), None));
    let replacement = Settings {
        language: "en".into(),
        ..launcher.settings().clone()
    };
    launcher.save_settings(replacement.clone()).unwrap();
    let saved = fs::read_to_string(files.settings()).unwrap();
    let table: toml::Table = toml::from_str(&saved).unwrap();
    assert_eq!(table["future"].as_str(), Some("keep me"));
    assert_eq!(table["download"]["other"].as_bool(), Some(false));
    assert_eq!(
        SettingsDocument::parse(saved.as_bytes())
            .unwrap()
            .document
            .settings,
        replacement
    );
}

#[test]
fn invalid_settings_file_is_quarantined_once_and_defaults_are_restored() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let path = files.settings();
    assert_eq!(
        SettingsDocument::parse(&vec![0; MAX_SETTINGS_BYTES + 1]).unwrap_err(),
        SettingsReset::TooLarge
    );
    assert_eq!(SettingsDocument::parse(&[0xff]).unwrap_err(), SettingsReset::Utf8);
    assert_eq!(
        SettingsDocument::parse(b"format = [").unwrap_err(),
        SettingsReset::Toml
    );
    for bad in [b"format = 2".as_slice(), b"format = 3".as_slice()] {
        fs::write(&path, bad).unwrap();
        let mut launcher = Launcher::open(&mut instance, false).unwrap();
        assert_eq!(launcher.settings(), &Settings::default());
        assert_eq!(launcher.take_settings_notices().1, Some(SettingsReset::Format));
        assert_eq!(launcher.take_settings_notices().1, None);
        assert!(!path.exists());
        assert_eq!(fs::read(path.with_extension("toml.bad")).unwrap(), bad);
    }
}

#[test]
fn interrupted_removal_recovers_using_the_saved_list() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let id = accept_url(
        &mut launcher,
        &mut HttpDouble::default(),
        SOURCE,
        &realm("alpha", "Alpha", &[&key], &[&key]),
    );
    drop(launcher);
    let cache = files.realm_cache(&id).unwrap();
    fs::create_dir_all(cache.root()).unwrap();
    let detached = files.platform().cache().join("_removed-alpha");
    let committed = files.platform().cache().join("_removed-gone");
    fs::rename(cache.root(), &detached).unwrap();
    fs::create_dir_all(&committed).unwrap();
    let _launcher = Launcher::open(&mut instance, false).unwrap();
    assert!(cache.root().is_dir());
    assert!(!detached.exists());
    assert!(!committed.exists());
}

#[test]
fn realm_bytes_and_source_recover_together_across_the_old_write_boundary() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let key = SecretKey::generate().unwrap().public_key();
    let keys = [&key];
    let original = realm("paired-realm", "Original", &keys, &keys);
    let replacement = realm("paired-realm", "Replacement", &keys, &keys);
    let replacement_url = "https://replacement.example.test/realm.csrealm";
    let mut http = HttpDouble::default();
    let id = accept_url(&mut launcher, &mut http, SOURCE, &original);
    let old_settings = fs::read(files.settings()).unwrap();
    let raw = files.accepted_realm(&id).unwrap();
    accept_url(&mut launcher, &mut http, replacement_url, &replacement);

    // This is the old interrupted-write state: the raw realm has been
    // replaced, but the settings still name its previous source URL.
    fs::write(files.settings(), &old_settings).unwrap();
    assert_eq!(fs::read(&raw).unwrap(), replacement);
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    assert_eq!(
        launcher.realms()[0].source.as_ref().unwrap().as_str(),
        replacement_url
    );
    assert_eq!(launcher.accepted_realm(&id).unwrap().name(), "Replacement");
    http.body(replacement_url, &replacement);
    assert!(matches!(
        launcher.refresh_at_start(&mut http).pop().unwrap().1,
        Ok(Refresh::Unchanged)
    ));

    // A stop can also happen immediately after the new record was committed,
    // before either legacy file was rewritten.
    fs::write(&raw, original).unwrap();
    let launcher = Launcher::open(&mut instance, false).unwrap();
    assert_eq!(
        launcher.realms()[0].source.as_ref().unwrap().as_str(),
        replacement_url
    );
    assert_eq!(fs::read(&raw).unwrap(), replacement);
}

#[test]
fn lch_031_launcher_settings_and_realm_records_have_no_password_field() {
    for source in [
        include_str!("../src/settings.rs"),
        include_str!("../src/realm_record.rs"),
        include_str!("../../cs-pack-core/src/realm.rs"),
    ] {
        assert!(!source.lines().map(str::trim_start).any(|line| {
            line.starts_with("password:")
                || line.starts_with("pub password:")
                || line.starts_with("pub fn password(")
        }));
    }
}

/// LCH-002A: the official build's `CS_DEFAULT_REALM`.
const BUILT_IN: &str = "https://content.crescentsiege.com/crescent.csrealm";

fn settings_text(files: &LauncherFiles) -> String {
    fs::read_to_string(files.settings()).unwrap_or_default()
}

fn marker(launcher: &Launcher<'_>, files: &LauncherFiles) -> Vec<String> {
    let read = SettingsDocument::parse(&fs::read(files.settings()).unwrap()).unwrap();
    let saved: Vec<_> = read
        .document
        .default_realms_added()
        .iter()
        .map(|url| url.to_string())
        .collect();
    assert!(read.warnings.is_empty(), "{:?}", read.warnings);
    // The session holds what it wrote: a reopened launcher sees the same list.
    assert_eq!(launcher.realms().len(), read.document.realms().len());
    saved
}

#[test]
fn t_lch_01_built_in_realm_is_added_once_without_confirmation() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let key = SecretKey::generate().unwrap().public_key();
    let bytes = realm("crescent", "Crescent", &[&key], &[&key]);
    let mut http = HttpDouble::default();

    // First start: fetched as LCH-010 fetches a URL, added with no proposal to confirm.
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    assert!(launcher.realms().is_empty());
    http.body(BUILT_IN, &bytes);
    let id = match launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap() {
        DefaultRealm::Added(id) => id,
        other => panic!("expected the built-in realm to be added: {other:?}"),
    };
    assert_eq!(id.as_str(), "crescent");
    assert_eq!(http.requests, [BUILT_IN]);
    let records = launcher.realms();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, id);
    assert_eq!(records[0].label, "Crescent");
    assert_eq!(records[0].source.as_ref().map(Url::as_str), Some(BUILT_IN));
    assert_eq!(launcher.accepted_realm(&id).unwrap().name(), "Crescent");
    assert_eq!(marker(&launcher, &files), [BUILT_IN]);
    assert!(settings_text(&files).contains(&format!("default_realms_added = [\"{BUILT_IN}\"]")));

    // A second start neither fetches nor adds it again; LCH-011 refreshes it as any URL realm.
    drop(launcher);
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    assert_eq!(
        launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap(),
        DefaultRealm::AlreadyAdded
    );
    assert_eq!(http.requests.len(), 1);
    assert_eq!(launcher.realms().len(), 1);

    // A build with a different built-in URL adds that one once too. A file whose ID is
    // already listed is not replaced without LCH-010's confirmation, only recorded.
    const OTHER: &str = "https://mirror.example.test/crescent.csrealm";
    let changed = realm("crescent", "Crescent Mirror", &[&key], &[&key]);
    http.body(OTHER, &changed);
    assert_eq!(
        launcher.add_default_realm(Some(OTHER), &mut http).unwrap(),
        DefaultRealm::Added(id.clone())
    );
    assert_eq!(launcher.realms().len(), 1);
    assert_eq!(launcher.accepted_realm(&id).unwrap().name(), "Crescent");
    assert_eq!(marker(&launcher, &files), [BUILT_IN, OTHER]);
    assert_eq!(
        launcher.add_default_realm(Some(OTHER), &mut http).unwrap(),
        DefaultRealm::AlreadyAdded
    );
    assert_eq!(http.requests.len(), 2);
}

#[test]
fn t_lch_01_removed_built_in_realm_stays_removed_until_added_by_its_link() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let key = SecretKey::generate().unwrap().public_key();
    let bytes = realm("crescent", "Crescent", &[&key], &[&key]);
    let mut http = HttpDouble::default();
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    http.body(BUILT_IN, &bytes);
    let DefaultRealm::Added(id) = launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap() else {
        panic!("expected the built-in realm to be added");
    };
    let removal = launcher.propose_removal(&id).unwrap();
    launcher.accept_removal(removal).unwrap();
    assert!(launcher.realms().is_empty());

    for _ in 0..2 {
        drop(launcher);
        launcher = Launcher::open(&mut instance, false).unwrap();
        assert_eq!(
            launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap(),
            DefaultRealm::AlreadyAdded
        );
        assert!(launcher.realms().is_empty());
    }
    assert_eq!(http.requests.len(), 1);
    assert_eq!(marker(&launcher, &files), [BUILT_IN]);

    // The player adds it again by its link, with LCH-010's confirmation.
    http.body(BUILT_IN, &bytes);
    let change = launcher
        .propose_realm(
            RealmInput::Link("csrealm://content.crescentsiege.com/crescent"),
            &mut http,
        )
        .unwrap();
    assert_eq!(change.string_id(), "launcher.realm.add");
    launcher.accept_realm(change).unwrap();
    assert_eq!(launcher.realms().len(), 1);
    drop(launcher);
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    assert_eq!(
        launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap(),
        DefaultRealm::AlreadyAdded
    );
    assert_eq!(launcher.realms().len(), 1);
}

type Respond = Box<dyn Fn(&mut HttpDouble)>;

#[test]
fn t_lch_01_failed_built_in_realm_fetch_adds_nothing_and_the_next_start_adds_it() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let key = SecretKey::generate().unwrap().public_key();
    let other = SecretKey::generate().unwrap().public_key();
    let bytes = realm("crescent", "Crescent", &[&key], &[&key]);
    let mut http = HttpDouble::default();
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    // Another realm the player already has keeps working whatever the built-in fetch does.
    let mine = accept_url(
        &mut launcher,
        &mut http,
        SOURCE,
        &realm("mine", "Mine", &[&other], &[&other]),
    );
    let invalid_key = String::from_utf8(bytes.clone()).unwrap().replacen(
        &STANDARD.encode(key.as_bytes()),
        &STANDARD.encode([0; 32]),
        1,
    );
    let failures: [(&str, Respond); 5] = [
        (
            "launcher.realm.fetch_failed",
            Box::new(|http| http.fail(BUILT_IN, io::Error::other("HTTP 404"))),
        ),
        (
            "launcher.realm.fetch_failed",
            Box::new(|http| http.fail(BUILT_IN, io::ErrorKind::TimedOut.into())),
        ),
        (
            "launcher.realm.invalid_url",
            Box::new(|http| {
                http.answer(
                    BUILT_IN,
                    FetchResponse::Redirect("http://content.crescentsiege.com/crescent.csrealm".into()),
                );
            }),
        ),
        (
            "launcher.realm.invalid_file",
            Box::new(|http| http.body(BUILT_IN, b"id = \"crescent\"\n")),
        ),
        (
            "launcher.realm.invalid_key",
            Box::new(move |http| http.body(BUILT_IN, invalid_key.as_bytes())),
        ),
    ];
    for (reason, respond) in failures {
        drop(launcher);
        launcher = Launcher::open(&mut instance, false).unwrap();
        respond(&mut http);
        let error = launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap_err();
        assert_eq!(error.string_id(), reason, "{error:?}");
        assert_eq!(launcher.realms().len(), 1);
        assert_eq!(launcher.realms()[0].id, mine);
        assert!(marker(&launcher, &files).is_empty());
        assert!(!settings_text(&files).contains("default_realms_added"));
    }

    drop(launcher);
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    http.body(BUILT_IN, &bytes);
    let DefaultRealm::Added(id) = launcher.add_default_realm(Some(BUILT_IN), &mut http).unwrap() else {
        panic!("expected the retry to add the built-in realm");
    };
    assert_eq!(
        launcher
            .realms()
            .iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>(),
        [mine, id]
    );
    assert_eq!(marker(&launcher, &files), [BUILT_IN]);
}

#[test]
fn t_lch_01_without_a_built_in_realm_the_list_starts_empty() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let mut http = HttpDouble::default();
    for value in [None, Some("")] {
        assert_eq!(
            launcher.add_default_realm(value, &mut http).unwrap(),
            DefaultRealm::NotConfigured
        );
    }
    assert!(launcher.realms().is_empty());
    assert!(http.requests.is_empty());
    assert!(!files.settings().exists());
}

#[test]
fn t_lch_01_a_non_https_built_in_realm_is_refused_at_each_start() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut http = HttpDouble::default();
    for value in [
        "http://content.crescentsiege.com/crescent.csrealm",
        "ftp://content.crescentsiege.com/crescent.csrealm",
        "csrealm://content.crescentsiege.com/crescent",
        "https://user:secret@content.crescentsiege.com/crescent.csrealm",
        "content.crescentsiege.com/crescent.csrealm",
    ] {
        for _ in 0..2 {
            let mut launcher = Launcher::open(&mut instance, false).unwrap();
            let error = launcher.add_default_realm(Some(value), &mut http).unwrap_err();
            assert!(
                matches!(error, RealmOperationError::InvalidUrl),
                "{value}: {error:?}"
            );
            assert_eq!(error.string_id(), "launcher.realm.invalid_url");
            assert!(launcher.realms().is_empty());
        }
    }
    assert!(http.requests.is_empty());
    assert!(!files.settings().exists());
}
