#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Update, verify and self-update work against in-memory hosts and a stepped
//! clock (TST-007). The production HTTPS transport is tested in `transport.rs`.

#[path = "unit_support/mod.rs"]
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::time::Duration;

use cs_formats::admitted::ADMITTED;
use cs_launcher::TimeSource;
use cs_launcher::realms::{Launcher, RealmInput};
use cs_launcher::update::{UpdateAction, UpdateError, UpdatePhase, check_client_start};
use cs_pack_core::realm::BuildHost;
use cs_pack_core::{AssetKind, BlobHash, BlobStore, Limits, Role, SecretKey, SupportedFormats, sign_release};
use cs_profile::{ApiVersion, ApiVersionError, PROFILE_API};
use support::{
    Asset, Behavior, FORMATS, Fixture, Gate, NoFetch, RELEASE, SIGNATURE, VERSIONS, blob_path, key_toml,
    partial_size, texture,
};
use tempfile::TempDir;

#[test]
fn t_lch_01_installs_and_rechecks_a_build_from_the_default_host() {
    let mut fixture = Fixture::new();
    let build_url = fixture.builds.url();
    let keys = format!("[{}]", key_toml(&fixture.build_key.public_key()));
    let default = BuildHost::from_toml(&build_url, &keys, false).unwrap();
    let mut instance = fixture.instance();
    let mut launcher = Launcher::open_with_build_host(&mut instance, false, Some(default)).unwrap();
    fixture.attach(&mut launcher);
    let file = fixture.realm_file(None);
    let change = launcher
        .propose_realm(RealmInput::File(&file), &mut NoFetch)
        .unwrap();
    assert_eq!(change.proposed().build_host.as_str(), build_url);
    launcher.accept_realm(change).unwrap();
    assert_eq!(
        fs::read(launcher.files().accepted_realm(&fixture.id).unwrap()).unwrap(),
        fs::read(file).unwrap()
    );

    fixture.build(1, "1.0.0", FORMATS);
    fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"content")]);
    let ready = fixture.run(&mut launcher).unwrap();
    let build_hash = BlobHash::digest(build_url.as_bytes()).to_string();
    assert!(
        ready
            .client
            .executable
            .starts_with(fixture.files.builds().join(&build_hash[..16]))
    );
    assert_eq!(ready.client.version.to_string(), "1.0.0");
    assert_eq!(fixture.builds.count(RELEASE), 1);
    assert_eq!(fixture.builds.count(SIGNATURE), 1);

    fixture.content.stop();
    let offline = fixture.run(&mut launcher).unwrap();
    assert!(offline.offline);
    assert_eq!(offline.client.executable, ready.client.executable);
}

#[test]
fn pkg_062_installs_unedited_client_formats_output() {
    // Match cs-client's write_formats, including its final newline.
    let kinds: BTreeMap<_, _> = ADMITTED
        .iter()
        .map(|entry| (entry.kind, [entry.oldest, entry.current]))
        .collect();
    let mut formats = Vec::new();
    serde_json::to_writer(
        &mut formats,
        &serde_json::json!({ "format": 1, "kinds": kinds, "profile_api": PROFILE_API.to_string() }),
    )
    .unwrap();
    writeln!(formats).unwrap();

    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", &formats);
    fixture.profile_content(1, PROFILE_API.major);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let ready = fixture.run(&mut launcher).unwrap();
    assert_eq!(ready.content.release.get(), 1);
    assert!(ready.client.executable.is_file());
    let install = ready.client.executable.parent().unwrap().parent().unwrap();
    assert_eq!(fs::read(install.join("formats.json")).unwrap(), formats);
}

#[test]
fn t_pkg_04_refuses_profile_api_major_different_from_the_build() {
    let fixture = Fixture::new();
    let build_api = ApiVersion {
        major: PROFILE_API.major + 1,
        minor: 0,
    };
    let formats = serde_json::json!({ "format": 1, "kinds": {"profile": [1, 1]}, "profile_api": build_api.to_string() });
    fixture.build(1, "1.0.0", &serde_json::to_vec(&formats).unwrap());
    fixture.profile_content(1, PROFILE_API.major);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let error = fixture.run(&mut launcher).unwrap_err();
    assert!(matches!(
        error,
        UpdateError::IncompatibleProfileApi {
            source: ApiVersionError::WrongPackageMajor { found, engine },
            ..
        } if found == PROFILE_API.major && engine == build_api
    ));
    assert!(!fixture.cache().current().exists());
}

#[test]
fn t_pkg_04_accepts_legacy_formats_without_profile_api() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", br#"{"format":1,"kinds":{"profile":[1,1]}}"#);
    fixture.profile_content(1, PROFILE_API.major + 1);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let ready = fixture.run(&mut launcher).unwrap();
    assert_eq!(ready.content.release.get(), 1);
    assert!(ready.client.executable.is_file());
}

#[test]
fn t_pkg_05_fetches_exactly_four_content_objects() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", br#"{"format":1,"kinds":{"texture":[1,1]}}"#);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let secret = Asset {
        id: "server/data.raw",
        kind: AssetKind::Raw,
        role: Role::Server,
        bytes: b"server only",
    };
    let first = fixture.content(
        1,
        VERSIONS,
        &[
            texture("textures/changed.ktx2", b"old"),
            texture("textures/stable.ktx2", b"stable"),
            secret,
        ],
    );
    fixture.run(&mut launcher).unwrap();
    assert_eq!(
        fixture.content.count(&blob_path(first.assets["server/data.raw"])),
        0
    );
    fixture.content.requests();

    let second = fixture.content(
        2,
        VERSIONS,
        &[
            texture("textures/changed.ktx2", b"new"),
            texture("textures/stable.ktx2", b"stable"),
            Asset {
                id: "server/data.raw",
                kind: AssetKind::Raw,
                role: Role::Server,
                bytes: b"new server only",
            },
        ],
    );
    let cache = fixture.cache();
    let stale_part = cache.blob_part(first.assets["textures/changed.ktx2"]);
    fs::write(&stale_part, b"stale partial").unwrap();
    assert_eq!(fixture.run(&mut launcher).unwrap().content.release.get(), 2);
    let requests = fixture.content.requests();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests.iter().map(|r| r.path.clone()).collect::<BTreeSet<_>>(),
        BTreeSet::from([
            RELEASE.to_owned(),
            SIGNATURE.to_owned(),
            blob_path(second.manifest),
            blob_path(second.assets["textures/changed.ktx2"]),
        ])
    );
    for request in &requests {
        assert_eq!(
            request.no_cache,
            matches!(request.path.as_str(), RELEASE | SIGNATURE)
        );
        assert_eq!(request.offset(), None);
    }
    assert!(!cache.blob(first.manifest).exists());
    assert!(!cache.blob(first.assets["textures/changed.ktx2"]).exists());
    assert!(!stale_part.exists());
}

#[test]
fn t_lch_03_client_content_pause_restart_and_corrupt_partial() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    fixture.build(1, "1.0.0", FORMATS);
    fixture.content(1, VERSIONS, &[texture("textures/large.ktx2", b"old")]);
    let previous = fixture.run(&mut launcher).unwrap();
    assert_eq!(previous.client.version.to_string(), "1.0.0");

    fixture.build(2, "2.0.0", FORMATS);
    let bytes = noisy_bytes(512 * 1024);
    let target = fixture.content(2, ("2.0.0", "2.1.0"), &[texture("textures/large.ktx2", &bytes)]);
    let hash = target.assets["textures/large.ktx2"];
    let url = blob_path(hash);
    let cache = fixture.cache();
    let part = cache.blob_part(hash);
    let first = Gate::default();
    fixture.content.behavior(
        &url,
        Behavior::Gated {
            gate: first.response(),
            first: 32 * 1024,
        },
    );

    let task = launcher
        .start_update(&fixture.id, UpdateAction::Start, Limits::default())
        .unwrap();
    let control = task.control();
    let running = || {
        assert!(
            !task.is_finished(),
            "update ended before {url} stopped at its gate"
        )
    };
    fixture.content.wait_held(&url, 1, running);
    assert_eq!(partial_size(&part), 32 * 1024);
    // Four seconds pass on the updater's clock with 32 KiB received.
    fixture.clock.advance(Duration::from_secs(4));
    let progress = control.progress();
    assert_eq!(progress.phase, UpdatePhase::Downloading);
    let total = progress.total_bytes.unwrap();
    assert!(total > progress.completed_bytes);
    assert!(progress.completed_bytes >= 32 * 1024);
    let speed = progress.completed_bytes as f64 / 4.0;
    assert!((progress.bytes_per_second - speed).abs() < 1e-6);
    let left = progress.time_left.unwrap().as_secs_f64();
    assert!((left - (total - progress.completed_bytes) as f64 / speed).abs() < 1e-3);
    control.pause();
    assert!(control.progress().paused);

    let second = Gate::default();
    fixture.content.behavior(
        &url,
        Behavior::Gated {
            gate: second.response(),
            first: 32 * 1024,
        },
    );
    first.open();
    control.resume();
    fixture.content.wait_held(&url, 2, running);
    assert_eq!(partial_size(&part), 64 * 1024);
    assert_eq!(fixture.content.count(&url), 2);

    // Closing the updater cancels its active transfer and leaves the part on disk.
    control.pause();
    second.open();
    drop(task);
    let offset = partial_size(&part);
    assert!((48 * 1024..bytes.len() as u64).contains(&offset));
    assert_eq!(fs::read_to_string(cache.current()).unwrap(), "live 1\n");
    let mut part_file = fs::OpenOptions::new().write(true).open(&part).unwrap();
    part_file.write_all(b"CORRUPT!").unwrap();
    drop(part_file);

    drop(instance);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    fixture.content.behavior(&url, Behavior::Normal);
    let ready = fixture.run(&mut launcher).unwrap();
    assert_eq!(ready.content.release.get(), 2);
    assert_eq!(ready.client.version.to_string(), "2.0.0");
    assert_eq!(ready.recommended.unwrap().to_string(), "2.1.0");
    assert_eq!(
        fs::read(&ready.client.executable).unwrap(),
        b"synthetic executable 2.0.0"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&ready.client.executable)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }
    assert!(!part.exists());
    assert!(!previous.client.executable.exists());
    let offsets: Vec<_> = fixture
        .content
        .requests()
        .iter()
        .filter(|request| request.path == url)
        .map(support::Request::offset)
        .collect();
    assert_eq!(offsets, [None, Some(32 * 1024), Some(offset as usize), None]);
}

#[test]
fn t_lch_04_offline_requires_verified_content_and_a_trusted_installed_build() {
    let mut fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"texture")]);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let ready = fixture.run(&mut launcher).unwrap();
    let mut settings = launcher.settings().clone();
    settings.download_tries = 2;
    settings.download_retry_s = 0.5;
    launcher.save_settings(settings).unwrap();

    let release = fixture.content.take(RELEASE);
    assert!(matches!(
        fixture.run(&mut launcher),
        Err(UpdateError::ReleaseFetch {
            unreachable: false,
            ..
        })
    ));
    fixture.content.put(RELEASE, release);
    fixture.content.stop();
    fixture.builds.requests();
    assert!(fixture.run(&mut launcher).unwrap().offline);
    assert!(fixture.builds.requests().is_empty());

    fs::write(&ready.client.executable, b"tampered executable").unwrap();
    assert!(matches!(
        fixture.run(&mut launcher),
        Err(UpdateError::Offline { .. })
    ));
    fs::write(&ready.client.executable, b"synthetic executable 1.0.0").unwrap();

    let replacement = SecretKey::generate().unwrap().public_key();
    fixture.accept(&mut launcher, &replacement);
    let error = fixture.run(&mut launcher).unwrap_err();
    assert!(error.to_string().contains("trusted build key"));

    fs::remove_file(fixture.cache().current()).unwrap();
    let error = fixture.run(&mut launcher).unwrap_err();
    assert!(matches!(error, UpdateError::Offline { .. }));
    assert!(
        error
            .to_string()
            .contains("network access is needed to download a content release")
    );

    let mut empty = Fixture::new();
    let mut empty_instance = empty.instance();
    let mut empty_launcher = empty.open(&mut empty_instance);
    let mut settings = empty_launcher.settings().clone();
    settings.download_tries = 1;
    empty_launcher.save_settings(settings).unwrap();
    empty.content.stop();
    assert!(
        empty
            .run(&mut empty_launcher)
            .unwrap_err()
            .to_string()
            .contains("network access is needed")
    );
}

#[test]
fn t_ops_02_release_before_blobs_keeps_previous_release_and_retries() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let first = fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"texture")]);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    fixture.run(&mut launcher).unwrap();

    let second = fixture.content(2, VERSIONS, &[texture("textures/one.ktx2", b"new texture")]);
    let late = blob_path(second.assets["textures/one.ktx2"]);
    let bytes = fixture.content.take(&late);
    assert!(matches!(
        fixture.run(&mut launcher),
        Err(UpdateError::Blob { .. })
    ));
    assert_eq!(fixture.content.count(&late), 5);
    assert_eq!(fs::read_to_string(fixture.cache().current()).unwrap(), "live 1\n");
    assert!(fixture.cache().blob(first.assets["textures/one.ktx2"]).exists());
    fixture.content.put(&late, bytes);
    assert_eq!(fixture.run(&mut launcher).unwrap().content.release.get(), 2);
    assert_eq!(fixture.content.count(&late), 6);
}

#[test]
fn rollback_and_changed_bytes_are_refused_before_package_fetch() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    fixture.content(2, VERSIONS, &[texture("textures/one.ktx2", b"v2")]);
    fixture.run(&mut launcher).unwrap();

    let same = fixture.content.take(RELEASE);
    let second_key = SecretKey::generate().unwrap();
    fixture.content.put(
        SIGNATURE,
        sign_release(&same, &[&fixture.content_key, &second_key]).unwrap(),
    );
    fixture.content.put(RELEASE, same);
    fixture.run(&mut launcher).unwrap();

    fixture.content.requests();
    fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"v1")]);
    assert!(matches!(
        fixture.run(&mut launcher),
        Err(UpdateError::Rollback { .. })
    ));
    assert_eq!(fixture.content.requests().len(), 2);

    fixture.content(2, VERSIONS, &[texture("textures/one.ktx2", b"rewritten v2")]);
    assert!(matches!(
        fixture.run(&mut launcher),
        Err(UpdateError::ChangedRelease { .. })
    ));
    assert_eq!(fixture.content.requests().len(), 2);

    fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"v1")]);
    let ready = launcher
        .start_update(&fixture.id, UpdateAction::ResetReleaseHistory, Limits::default())
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(ready.content.release.get(), 1);
}

#[test]
fn bad_signature_retries_the_pair_and_refuses_it() {
    let fixture = Fixture::new();
    fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"texture")]);
    let release = fixture.content.take(RELEASE);
    let unknown = SecretKey::generate().unwrap();
    fixture
        .content
        .put(SIGNATURE, sign_release(&release, &[&unknown]).unwrap());
    fixture.content.put(RELEASE, release);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    assert!(matches!(
        fixture.run(&mut launcher),
        Err(UpdateError::Signature(_))
    ));
    assert_eq!(
        fixture
            .content
            .requests()
            .iter()
            .map(|request| request.path.as_str())
            .collect::<Vec<_>>(),
        [RELEASE, SIGNATURE, RELEASE, SIGNATURE]
    );
    assert!(fixture.clock.elapsed() >= Duration::from_secs(5));
    assert!(!fixture.cache().current().exists());
}

#[test]
fn wrong_blob_is_fetched_twice_and_never_published() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let release = fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"right")]);
    let hash = release.assets["textures/one.ktx2"];
    let path = blob_path(hash);
    let original = fixture.content.take(&path);
    let temp = TempDir::new().unwrap();
    let store = BlobStore::new(temp.path(), Limits::default());
    let wrong = store.write(b"wrong", true).unwrap();
    assert_eq!(wrong.stored_size, original.len() as u64);
    fixture
        .content
        .put(&path, fs::read(store.blob_path(wrong.hash)).unwrap());

    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let error = fixture.run(&mut launcher).unwrap_err();
    assert!(matches!(error, UpdateError::Blob { .. }));
    assert!(error.to_string().contains("textures/one.ktx2"));
    assert!(error.to_string().contains("hash mismatch"));
    assert_eq!(fixture.content.count(&path), 2);
    assert!(!fixture.cache().blob(hash).exists());
    assert!(!fixture.cache().current().exists());
}

#[test]
fn over_limit_assets_and_chunked_metadata_are_refused() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let bytes = noisy_bytes(1024);
    let release = fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", &bytes)]);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let limits = Limits {
        max_asset_size: 512,
        ..Limits::default()
    };
    let error = launcher
        .start_update(&fixture.id, UpdateAction::Start, limits)
        .unwrap()
        .wait()
        .unwrap_err();
    assert!(matches!(
        error,
        UpdateError::Package(cs_pack_core::Error::LimitExceeded { .. })
    ));
    assert_eq!(
        fixture
            .content
            .count(&blob_path(release.assets["textures/one.ktx2"])),
        0
    );

    fixture.content.put(RELEASE, vec![0; 1024]);
    fixture.content.behavior(RELEASE, Behavior::Chunked);
    let limits = Limits {
        max_manifest_size: 512,
        ..Limits::default()
    };
    let error = launcher
        .start_update(&fixture.id, UpdateAction::Start, limits)
        .unwrap()
        .wait()
        .unwrap_err();
    assert!(matches!(
        error,
        UpdateError::ReleaseFetch {
            unreachable: false,
            ..
        }
    ));
    assert!(error.to_string().contains("byte limit"));
    assert!(!fixture.cache().current().exists());
}

#[test]
fn verify_files_repairs_distinct_client_blobs_and_manifests() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let assets = [
        texture("textures/one.ktx2", b"shared"),
        texture("textures/two.ktx2", b"shared"),
        Asset {
            id: "server/shared.raw",
            kind: AssetKind::Raw,
            role: Role::Server,
            bytes: b"shared",
        },
        Asset {
            id: "server/unique.raw",
            kind: AssetKind::Raw,
            role: Role::Server,
            bytes: b"server only",
        },
    ];
    let release = fixture.content(1, VERSIONS, &assets);
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let installed = fixture.run(&mut launcher).unwrap();
    let cache = fixture.cache();
    let shared = release.assets["textures/one.ktx2"];
    fixture.content.requests();
    fs::write(cache.blob(shared), b"corrupt").unwrap();

    fixture.run(&mut launcher).unwrap();
    let requests = fixture.content.requests();
    assert_eq!(requests.len(), 2, "the normal update trusts existing blob paths");
    fs::write(cache.package_manifest(release.manifest), b"corrupt manifest").unwrap();

    fs::remove_file(installed.client.executable).unwrap();
    launcher
        .verify_files(&fixture.id, Limits::default())
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        fixture
            .content
            .requests()
            .into_iter()
            .map(|request| request.path)
            .collect::<Vec<_>>(),
        [blob_path(release.manifest), blob_path(shared)]
    );
    assert_eq!(
        cache.blob_store(Limits::default()).read(shared, 6).unwrap(),
        b"shared"
    );
    assert!(!cache.blob(release.assets["server/unique.raw"]).exists());
}

#[test]
fn lch_033_versions_and_network_free_client_start_check() {
    let fixture = Fixture::new();
    fixture.build(1, "1.2.0+linux", FORMATS);
    fixture.content(
        1,
        ("1.2.0+other", "2.0.0"),
        &[texture("textures/one.ktx2", b"texture")],
    );
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let ready = fixture.run(&mut launcher).unwrap();
    assert_eq!(ready.recommended.unwrap().to_string(), "2.0.0");
    let realm = launcher.accepted_realm(&fixture.id).unwrap();
    let mut formats = SupportedFormats::new();
    formats.support(AssetKind::Texture, 1..=1);
    assert_eq!(
        check_client_start(
            &fixture.cache(),
            &realm,
            &ready.client.version,
            &formats,
            Limits::default()
        )
        .unwrap()
        .release
        .get(),
        1
    );
    assert!(matches!(
        check_client_start(
            &fixture.cache(),
            &realm,
            &ready.client.version,
            &SupportedFormats::new(),
            Limits::default()
        ),
        Err(UpdateError::UnsupportedFormat { .. })
    ));

    fixture.content(2, ("1.3.0", "2.0.0"), &[texture("textures/one.ktx2", b"texture")]);
    let error = fixture.run(&mut launcher).unwrap_err();
    assert_eq!(
        error.to_string(),
        "client 1.2.0+linux is too old; this realm requires 1.3.0"
    );
    assert_eq!(fs::read_to_string(fixture.cache().current()).unwrap(), "live 1\n");
}

#[test]
fn default_eight_downloads_share_the_bandwidth_limit() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let bytes = noisy_bytes(16 * 1024);
    let variants: Vec<_> = (0..9)
        .map(|n| {
            let mut data = bytes.clone();
            data.push(n);
            (format!("textures/{n}.ktx2"), data)
        })
        .collect();
    let assets: Vec<_> = variants.iter().map(|(id, bytes)| texture(id, bytes)).collect();
    let release = fixture.content(1, VERSIONS, &assets);
    let paths: Vec<_> = release.assets.values().map(|hash| blob_path(*hash)).collect();
    let gate = Gate::default();
    for path in &paths {
        fixture.content.behavior(path, Behavior::Gate(gate.response()));
    }
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let mut settings = launcher.settings().clone();
    settings.bandwidth_kib = 128;
    launcher.save_settings(settings).unwrap();
    let task = launcher
        .start_update(&fixture.id, UpdateAction::Start, Limits::default())
        .unwrap();
    let count = || {
        paths
            .iter()
            .map(|path| fixture.content.count(path))
            .sum::<usize>()
    };
    let started = fixture.content.wait_for_requests(
        8,
        |request| paths.contains(&request.path),
        || {
            assert!(
                !task.is_finished(),
                "update ended before eight blob requests arrived"
            )
        },
    );
    assert_eq!(started, 8);
    let opened = fixture.clock.elapsed();
    gate.open();
    let control = task.control();
    task.wait().unwrap();
    // 9 × 16 KiB at 128 KiB/s takes more than a second on the updater's clock.
    assert!(fixture.clock.elapsed() - opened >= Duration::from_secs(1));
    assert_eq!(count(), 9);
    let progress = control.progress();
    assert_eq!(progress.completed_bytes, progress.total_bytes.unwrap());
    assert_eq!(progress.time_left, Some(Duration::ZERO));
}

#[test]
fn range_can_restart_on_200_and_mismatched_206_and_promote_a_complete_part() {
    let fixture = Fixture::new();
    fixture.build(1, "1.0.0", FORMATS);
    let assets = [
        texture("textures/ignored.ktx2", b"range ignored"),
        texture("textures/mismatched.ktx2", b"bad range"),
        texture("textures/complete.ktx2", b"complete partial"),
    ];
    let release = fixture.content(1, VERSIONS, &assets);
    let cache = fixture.cache();
    for asset in &assets {
        let hash = release.assets[asset.id];
        let name = blob_path(hash);
        let data = fixture.content.take(&name);
        let part = cache.blob_part(hash);
        fs::create_dir_all(part.parent().unwrap()).unwrap();
        if asset.id.contains("complete") {
            fs::write(part, data).unwrap();
        } else {
            fs::write(part, &data[..8]).unwrap();
            fixture.content.put(&name, data);
            fixture.content.behavior(
                &name,
                if asset.id.contains("ignored") {
                    Behavior::IgnoreRange
                } else {
                    Behavior::BadRange
                },
            );
        }
    }
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    fixture.run(&mut launcher).unwrap();
    let requests = fixture.content.requests();
    let offsets = |id: &str| {
        let name = blob_path(release.assets[id]);
        requests
            .iter()
            .filter(|request| request.path == name)
            .map(support::Request::offset)
            .collect::<Vec<_>>()
    };
    assert_eq!(offsets("textures/ignored.ktx2"), [Some(8)]);
    assert_eq!(offsets("textures/mismatched.ktx2"), [Some(8), None]);
    assert!(offsets("textures/complete.ktx2").is_empty());
}

/// PKG-061: the launcher updates itself from the `launcher.<platform>` package
/// of its build host's release, before any client or content work, and
/// starts the swapped-in program with the same arguments.
#[cfg(target_os = "linux")]
#[test]
fn pkg_061_newer_launcher_package_is_verified_swapped_in_and_restarted_first() {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    use cs_launcher::update::launcher::{BuildHost as OwnHost, Installation, SelfUpdate};
    use semver::Version;
    use support::{Package, client_assets, publish_packages};
    use url::Url;

    let fixture = Fixture::new();
    let install = fixture.folder.path().join("install");
    fs::create_dir_all(&install).unwrap();
    let path = install.join("cs-launcher");
    fs::write(&path, b"old launcher").unwrap();
    let launcher_assets = [
        Asset {
            id: "cs-launcher",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: b"new launcher",
        },
        Asset {
            id: "cs-launcher.appimage",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: b"new appimage",
        },
    ];
    let client = client_assets(b"synthetic executable 0.2.0", FORMATS);
    let published = publish_packages(
        &fixture.builds,
        &fixture.build_key,
        "builds",
        1,
        &[
            Package {
                name: "client.linux-x86-64",
                version: "0.2.0",
                profile_api: None,
                assets: &client,
            },
            Package {
                name: "launcher.linux-x86-64",
                version: "0.2.0",
                profile_api: None,
                assets: &launcher_assets,
            },
        ],
        ("0.2.0", "0.2.0"),
    );
    let launcher_package = &published[1];
    let own = OwnHost::new(
        Url::parse(&fixture.builds.url()).unwrap(),
        vec![fixture.build_key.public_key()],
    )
    .unwrap();
    type Restart = (OsString, Vec<OsString>, Option<OsString>);
    let restarts: Arc<Mutex<Vec<Restart>>> = Arc::default();
    let recorded = restarts.clone();
    let installation = Installation::resolve(&path, None)
        .unwrap()
        .with_restart(move |command| {
            let marker = command
                .get_envs()
                .find(|(name, _)| *name == OsStr::new("CS_LAUNCHER_REPLACEMENT"))
                .and_then(|(_, value)| value.map(OsStr::to_owned));
            recorded.lock().unwrap().push((
                command.get_program().to_owned(),
                command.get_args().map(OsStr::to_owned).collect(),
                marker,
            ));
            Ok(())
        });
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    let args = [OsString::from("csrealm://realm.example.test/synthetic")];
    let binary = blob_path(launcher_package.assets["cs-launcher"]);

    assert!(matches!(
        launcher
            .check_self_update(Some(&own), &installation, &Version::new(0, 2, 0), &args)
            .unwrap(),
        SelfUpdate::Current
    ));
    assert_eq!(fixture.builds.count(RELEASE), 1);
    assert_eq!(fixture.builds.count(&binary), 0);
    assert!(restarts.lock().unwrap().is_empty());

    assert!(matches!(
        launcher
            .check_self_update(Some(&own), &installation, &Version::new(0, 1, 0), &args)
            .unwrap(),
        SelfUpdate::Restarted(version) if version == Version::new(0, 2, 0)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"new launcher");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(
        *restarts.lock().unwrap(),
        [(
            path.clone().into_os_string(),
            args.to_vec(),
            Some(OsString::from("1"))
        )]
    );
    assert_eq!(fixture.builds.count(&binary), 1);
    assert_eq!(
        fixture
            .builds
            .count(&blob_path(launcher_package.assets["cs-launcher.appimage"])),
        0
    );
    assert_eq!(
        fixture
            .builds
            .count(&blob_path(published[0].assets["bin/cs-client"])),
        0
    );
    assert!(fixture.content.requests().is_empty());
    assert_eq!(fs::read_dir(&install).unwrap().count(), 1);
}

fn noisy_bytes(count: usize) -> Vec<u8> {
    let mut seed = 298_137_u32;
    (0..count)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        })
        .collect()
}
