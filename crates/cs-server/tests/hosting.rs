//! T-OPS-02 models a static content host and polls it at each upload boundary.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::fs;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::mpsc;
use std::thread;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_pack_core::{
    AssetKind, BlobHash, BlobStore, ClientVersions, Limits, PackageAsset, PackageBuilder, Realm,
    ReleaseHistory, ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, SupportedFormats,
    sign_release, verify_release,
};
use semver::Version;
use tempfile::TempDir;
use time::OffsetDateTime;

const RELEASE: &str = "channels/live.release";
const SIGNATURE: &str = "channels/live.release.sig";

struct Publication {
    public_assets: Vec<BlobHash>,
    server_only: BlobHash,
    package_manifest: BlobHash,
    release: Vec<u8>,
    signature: Vec<u8>,
}

fn publication(store: &BlobStore, realm: &Realm, key: &SecretKey, number: u64) -> Publication {
    let version = Version::new(number, 0, 0);
    let mut builder = PackageBuilder::new(store, "test.publication".parse().unwrap(), version.clone());
    let client_bytes = format!("client content {number}");
    let both_bytes = format!("shared content {number}");
    let server_bytes = format!("server content {number}");
    for (id, role, bytes) in [
        ("client.txt", Role::Client, &client_bytes),
        ("both.txt", Role::Both, &both_bytes),
        ("shared-with-client.txt", Role::Server, &client_bytes),
        ("server.txt", Role::Server, &server_bytes),
    ] {
        builder
            .add_asset(PackageAsset {
                id: id.parse().unwrap(),
                kind: AssetKind::Raw,
                format: 1,
                role,
                bytes: bytes.as_bytes(),
                already_compressed: false,
            })
            .unwrap();
    }
    let (package, package_manifest) = builder.build().unwrap();
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: realm.id().clone(),
            channel: realm.channel().clone(),
            release: NonZeroU64::new(number).unwrap(),
        },
        OffsetDateTime::UNIX_EPOCH,
        vec![ReleasePackage {
            name: package.name().clone(),
            version,
            manifest_hash: package_manifest,
        }],
        ClientVersions {
            minimum: Version::new(0, 1, 0),
            recommended: Version::new(0, 1, 0),
        },
    )
    .unwrap()
    .encode_zstd(store.limits())
    .unwrap();
    let signature = sign_release(&release, &[key]).unwrap();
    Publication {
        public_assets: vec![
            BlobHash::digest(client_bytes.as_bytes()),
            BlobHash::digest(both_bytes.as_bytes()),
        ],
        server_only: BlobHash::digest(server_bytes.as_bytes()),
        package_manifest,
        release,
        signature,
    }
}

// An object becomes visible at its final URL only after its upload completes.
fn upload(destination: &Path, bytes: &[u8]) {
    let parent = destination.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    let staging = tempfile::NamedTempFile::new_in(parent).unwrap();
    fs::write(staging.path(), bytes).unwrap();
    staging.persist(destination).unwrap();
}

#[test]
fn t_ops_02_polling_never_observes_an_authenticated_release_with_missing_blobs() {
    let publisher = TempDir::new().unwrap();
    let public = TempDir::new().unwrap();
    let local = TempDir::new().unwrap();
    let source = BlobStore::new(publisher.path(), Limits::default());
    let host = BlobStore::new(public.path(), Limits::default());
    let key = SecretKey::generate().unwrap();
    let realm = Realm::parse(
        format!(
            r#"
id = "test-publication"
name = "Test Publication"
content_url = "https://content.example.invalid"
content_keys = [{{ id = "{}", key = "{}" }}]
build_url = "https://builds.example.invalid"
build_keys = []
[login]
host = "127.0.0.1"
port = 15100
"#,
            key.public_key().id(),
            STANDARD.encode(key.public_key().as_bytes())
        )
        .as_bytes(),
        false,
    )
    .unwrap();
    let first = publication(&source, &realm, &key, 1);
    let next = publication(&source, &realm, &key, 2);
    let release_path = public.path().join(RELEASE);
    let sig_path = public.path().join(SIGNATURE);
    let upload_blob = |hash| upload(&host.blob_path(hash), &fs::read(source.blob_path(hash)).unwrap());
    for &hash in &first.public_assets {
        upload_blob(hash);
    }
    upload_blob(first.package_manifest);
    upload(&release_path, &first.release);
    upload(&sig_path, &first.signature);

    let history = ReleaseHistory::open(local.path().join("history.json")).unwrap();
    let mut formats = SupportedFormats::new();
    formats.support(AssetKind::Raw, 1..=1);
    thread::scope(|scope| {
        let (stage, poll) = mpsc::channel::<()>();
        let (observed, result) = mpsc::channel();
        let release_path = &release_path;
        let sig_path = &sig_path;
        let host = &host;
        scope.spawn(move || {
            while poll.recv().is_ok() {
                let verified = verify_release(
                    &fs::read(release_path).unwrap(),
                    &fs::read(sig_path).unwrap(),
                    &realm,
                    &history,
                    host,
                    &formats,
                );
                let release = verified.ok().map(|verified| {
                    let resolver = verified.resolver();
                    assert_eq!(resolver.assets_for(Role::Client).count(), 2);
                    // verify_release authenticates the manifests; assets are checked on read.
                    // Check every required blob before recording what this poll observed.
                    for asset in resolver.assets_for(Role::Client) {
                        resolver.read(&asset.entry().id).unwrap();
                    }
                    verified.identity().release.get()
                });
                observed.send(release).unwrap();
            }
        });
        let expect_poll = |expected| {
            stage.send(()).unwrap();
            assert_eq!(result.recv().unwrap(), expected);
        };
        expect_poll(Some(1));
        for &hash in &next.public_assets {
            upload_blob(hash);
            expect_poll(Some(1));
        }
        upload_blob(next.package_manifest);
        expect_poll(Some(1));
        upload(release_path, &next.release);
        expect_poll(None); // The previous signature cannot authenticate the new bytes.
        upload(sig_path, &next.signature);
        expect_poll(Some(2));
    });
    assert!(!host.blob_path(first.server_only).exists());
    assert!(!host.blob_path(next.server_only).exists());
}
