//! In-memory doubles for the launcher's update tests (TST-007).
//!
//! The content and build hosts are [`Host`]s on an in-memory [`Net`], which
//! the launcher uses as its [`ObjectTransport`]. Releases, manifests and blobs
//! are built by the real `cs-pack-core` writers and signed with real keys. The
//! updater's clock is a [`ManualClock`]: retry delays and the bandwidth
//! schedule move it forward instead of blocking. No socket, process or
//! wall-clock wait is involved.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_launcher::ManualClock;
use cs_launcher::cache::RealmCache;
use cs_launcher::files::LauncherFiles;
use cs_launcher::http::{HttpError, ObjectRequest, ObjectTransport};
use cs_launcher::instance::{OpenRequest, PrimaryInstance, Start, start};
use cs_launcher::realms::{FetchRequest, FetchResponse, HttpClient, Launcher, RealmInput};
use cs_launcher::update::{ReadyToPlay, UpdateAction, UpdateError};
use cs_pack_core::{
    AssetKind, BlobHash, BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder, RealmId,
    ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, TrustedKey, sign_release,
};
use cs_platform::paths::{BaseFolders, Paths, Platform};
use tempfile::TempDir;
use time::macros::datetime;
use ureq::Body;
use ureq::http::Response;

/// How long a test waits on a condition before checking that the update it
/// watches is still running. Only a watchdog: nothing waits for time to pass.
pub const POLL_INTERVAL: Duration = Duration::from_millis(5);
pub const RELEASE: &str = "/channels/live.release";
pub const SIGNATURE: &str = "/channels/live.release.sig";
pub const REALM: &str = "test-realm";

pub struct Fixture {
    pub folder: TempDir,
    pub net: Net,
    pub content: Host,
    pub builds: Host,
    pub content_key: SecretKey,
    pub build_key: SecretKey,
    pub files: LauncherFiles,
    pub id: RealmId,
    /// The updater's stepped clock.
    pub clock: ManualClock,
}

impl Fixture {
    pub fn new() -> Self {
        let folder = TempDir::new().unwrap();
        let root = folder.path();
        let paths = Paths::resolve(&root.join("install/cs-launcher"), Platform::Linux, || {
            Ok(BaseFolders {
                config: root.join("config"),
                cache: root.join("cache"),
                state: root.join("state"),
                pictures: root.join("pictures"),
            })
        })
        .unwrap();
        let net = Net::default();
        Self {
            content: Host::new(&net, "content"),
            builds: Host::new(&net, "builds"),
            net,
            folder,
            content_key: SecretKey::generate().unwrap(),
            build_key: SecretKey::generate().unwrap(),
            files: LauncherFiles::new(paths),
            id: REALM.parse().unwrap(),
            clock: ManualClock::new(),
        }
    }

    pub fn instance(&self) -> PrimaryInstance {
        let Start::Primary { instance, .. } = start(self.files.clone(), &OpenRequest::Focus).unwrap() else {
            panic!("expected primary launcher");
        };
        instance
    }

    /// Point `launcher`'s update work at the in-memory hosts and the stepped clock.
    pub fn attach(&self, launcher: &mut Launcher<'_>) {
        launcher.set_update_io(Arc::new(self.net.clone()), Arc::new(self.clock.clone()));
    }

    pub fn open<'a>(&self, instance: &'a mut PrimaryInstance) -> Launcher<'a> {
        let mut launcher = Launcher::open(instance, false).unwrap();
        self.attach(&mut launcher);
        if launcher.realms().is_empty() {
            self.accept(&mut launcher, &self.build_key.public_key());
        }
        launcher
    }

    pub fn accept(&self, launcher: &mut Launcher<'_>, build_key: &TrustedKey) {
        let file = self.realm_file(Some(build_key));
        // A realm file opened from disk is never fetched.
        let change = launcher
            .propose_realm(RealmInput::File(&file), &mut NoFetch)
            .unwrap();
        launcher.accept_realm(change).unwrap();
    }

    pub fn realm_file(&self, build_key: Option<&TrustedKey>) -> std::path::PathBuf {
        let content = key_toml(&self.content_key.public_key());
        let build = build_key.map_or_else(String::new, |key| {
            format!(
                "build_url = \"{}\"\nbuild_keys = [{}]\n",
                self.builds.url(),
                key_toml(key)
            )
        });
        let realm = format!(
            "id = \"{REALM}\"\nname = \"Synthetic Realm\"\ncontent_url = \"{}\"\ncontent_keys = [{content}]\n\
             {build}[login]\nhost = \"localhost\"\nport = 12345\n",
            self.content.url(),
        );
        let file = self.folder.path().join("synthetic.csrealm");
        fs::write(&file, realm).unwrap();
        file
    }

    pub fn run(&self, launcher: &mut Launcher<'_>) -> Result<ReadyToPlay, UpdateError> {
        launcher
            .start_update(&self.id, UpdateAction::Start, Limits::default())?
            .wait()
    }

    pub fn cache(&self) -> RealmCache {
        self.files.realm_cache(&self.id).unwrap()
    }

    pub fn platform() -> &'static str {
        match std::env::consts::OS {
            "windows" => "windows-x86-64",
            "macos" => "macos-aarch64",
            _ => "linux-x86-64",
        }
    }

    pub fn build(&self, number: u64, version: &str, formats: &[u8]) -> Published {
        let executable = format!("synthetic executable {version}");
        let assets = client_assets(executable.as_bytes(), formats);
        publish(
            &self.builds,
            &self.build_key,
            "builds",
            number,
            (&format!("client.{}", Self::platform()), version, None),
            (version, version),
            &assets,
        )
    }

    pub fn content(&self, number: u64, versions: (&str, &str), assets: &[Asset<'_>]) -> Published {
        publish(
            &self.content,
            &self.content_key,
            REALM,
            number,
            ("test.synthetic", "1.0.0", None),
            versions,
            assets,
        )
    }

    pub fn profile_content(&self, number: u64, major: u32) -> Published {
        let profile = format!("name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '{major}.0'\n");
        publish(
            &self.content,
            &self.content_key,
            REALM,
            number,
            ("test.synthetic", "1.0.0", Some(major)),
            VERSIONS,
            &[Asset {
                id: "profile/profile.toml",
                kind: AssetKind::Profile,
                role: Role::Both,
                bytes: profile.as_bytes(),
            }],
        )
    }
}

/// A realm-file transport for inputs that are never fetched.
#[derive(Debug)]
pub struct NoFetch;

impl HttpClient for NoFetch {
    fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
        panic!("unexpected realm fetch of {}", request.url);
    }
}

/// The assets of a `client.<platform>` build package (PKG-062).
pub fn client_assets<'a>(executable: &'a [u8], formats: &'a [u8]) -> [Asset<'a>; 3] {
    let exe = if cfg!(windows) {
        "bin/cs-client.exe"
    } else {
        "bin/cs-client"
    };
    [
        Asset {
            id: exe,
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: executable,
        },
        Asset {
            id: "bin/support.dat",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: b"support file",
        },
        Asset {
            id: "formats.json",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: formats,
        },
    ]
}

pub fn key_toml(key: &TrustedKey) -> String {
    format!(
        r#"{{ id = "{}", key = "{}" }}"#,
        key.id(),
        STANDARD.encode(key.as_bytes())
    )
}

pub struct Asset<'a> {
    pub id: &'a str,
    pub kind: AssetKind,
    pub role: Role,
    pub bytes: &'a [u8],
}

pub fn texture<'a>(id: &'a str, bytes: &'a [u8]) -> Asset<'a> {
    Asset {
        id,
        kind: AssetKind::Texture,
        role: Role::Client,
        bytes,
    }
}

pub struct Published {
    pub manifest: BlobHash,
    pub assets: HashMap<String, BlobHash>,
}

pub fn publish(
    host: &Host,
    key: &SecretKey,
    realm: &str,
    number: u64,
    (name, version, profile_api): (&str, &str, Option<u32>),
    versions: (&str, &str),
    assets: &[Asset<'_>],
) -> Published {
    let package = Package {
        name,
        version,
        profile_api,
        assets,
    };
    publish_packages(host, key, realm, number, &[package], versions)
        .pop()
        .unwrap()
}

/// One package of a release that [`publish_packages`] publishes.
pub struct Package<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub profile_api: Option<u32>,
    pub assets: &'a [Asset<'a>],
}

/// Publish one signed release holding several packages, in order, through
/// the real package builder, release writer and signer.
pub fn publish_packages(
    host: &Host,
    key: &SecretKey,
    realm: &str,
    number: u64,
    packages: &[Package<'_>],
    versions: (&str, &str),
) -> Vec<Published> {
    let folder = TempDir::new().unwrap();
    let limits = Limits::default();
    let store = BlobStore::new(folder.path(), limits);
    let mut published = Vec::new();
    let mut entries = Vec::new();
    for package in packages {
        let mut builder = PackageBuilder::new(
            &store,
            package.name.parse().unwrap(),
            package.version.parse().unwrap(),
        );
        builder.set_profile_api(package.profile_api);
        for asset in package.assets {
            builder
                .add_asset(PackageAsset {
                    id: asset.id.parse().unwrap(),
                    kind: asset.kind,
                    role: asset.role,
                    format: 1,
                    bytes: asset.bytes,
                    already_compressed: true,
                })
                .unwrap();
        }
        let (manifest, hash) = builder.build().unwrap();
        for asset in manifest.assets() {
            host.put(
                &blob_path(asset.hash),
                fs::read(store.blob_path(asset.hash)).unwrap(),
            );
        }
        host.put(&blob_path(hash), fs::read(store.blob_path(hash)).unwrap());
        entries.push(ReleasePackage {
            name: manifest.name().clone(),
            version: manifest.version().clone(),
            manifest_hash: hash,
        });
        published.push(Published {
            manifest: hash,
            assets: manifest
                .assets()
                .iter()
                .map(|entry| (entry.id.to_string(), entry.hash))
                .collect(),
        });
    }
    let release = ReleaseManifest::new(
        ReleaseIdentity {
            realm: realm.parse().unwrap(),
            channel: Channel::default(),
            release: NonZeroU64::new(number).unwrap(),
        },
        datetime!(2026-01-01 00:00 UTC),
        entries,
        ClientVersions {
            minimum: versions.0.parse().unwrap(),
            recommended: versions.1.parse().unwrap(),
        },
    )
    .unwrap()
    .encode_zstd(&limits)
    .unwrap();
    let signature = sign_release(&release, &[key]).unwrap();
    host.put(RELEASE, release);
    host.put(SIGNATURE, signature);
    published
}

pub fn blob_path(hash: BlobHash) -> String {
    let hash = hash.to_string();
    format!("/blobs/{}/{hash}", &hash[..2])
}

/// Orders requests across every host in the test process.
static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static HOSTS: AtomicU64 = AtomicU64::new(0);

/// One request the updater made, as the transport received it.
#[derive(Debug)]
pub struct Request {
    /// Arrival order over all hosts.
    pub sequence: u64,
    pub path: String,
    /// The resume offset, sent as `Range: bytes=<offset>-` when non-zero.
    pub range: Option<usize>,
    /// Whether the request asks for `Cache-Control: no-cache`.
    pub no_cache: bool,
}

impl Request {
    pub fn offset(&self) -> Option<usize> {
        self.range
    }
}

#[derive(Default)]
pub struct Gate {
    response: ResponseGate,
}

impl Gate {
    pub fn response(&self) -> ResponseGate {
        self.response.clone()
    }

    pub fn open(&self) {
        let (open, changed) = self.response.0.as_ref();
        *lock(open) = true;
        changed.notify_all();
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.open();
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResponseGate(Arc<(Mutex<bool>, Condvar)>);

impl ResponseGate {
    fn wait(&self) {
        let (open, changed) = self.0.as_ref();
        drop(changed.wait_while(lock(open), |open| !*open).unwrap());
    }
}

#[derive(Clone, Debug)]
pub enum Behavior {
    Normal,
    /// Hold the response until the gate opens.
    Gate(ResponseGate),
    /// Send the first bytes of the body, then hold the rest until the gate opens.
    Gated {
        gate: ResponseGate,
        first: usize,
    },
    /// Answer a range request with the whole object.
    IgnoreRange,
    /// Answer a range request with a `206` whose range starts at 0.
    BadRange,
    /// Send the body without a length.
    Chunked,
}

#[derive(Clone)]
struct Object {
    bytes: Arc<Vec<u8>>,
    behavior: Behavior,
}

#[derive(Default)]
struct ServerState {
    requests: Vec<Request>,
    objects: HashMap<String, Object>,
    /// How often a gated body has stopped at its gate, per path.
    held: HashMap<String, usize>,
    stopped: bool,
}

#[derive(Default)]
struct SharedServer {
    state: Mutex<ServerState>,
    changed: Condvar,
}

impl SharedServer {
    fn state(&self) -> MutexGuard<'_, ServerState> {
        lock(&self.state)
    }
}

/// The in-memory network: routes each request to the [`Host`] its URL names.
#[derive(Clone, Default)]
pub struct Net(Arc<Mutex<HashMap<String, Arc<SharedServer>>>>);

impl std::fmt::Debug for Net {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Net")
    }
}

impl ObjectTransport for Net {
    fn fetch(&self, request: ObjectRequest<'_>) -> Result<Response<Body>, HttpError> {
        if request.url.scheme() != "https" {
            return Err(HttpError::Url);
        }
        let server = lock(&self.0)
            .get(request.url.host_str().unwrap_or_default())
            .cloned()
            .ok_or(HttpError::Connection)?;
        respond(&server, request)
    }
}

pub struct Host {
    name: String,
    shared: Arc<SharedServer>,
}

impl Host {
    pub fn new(net: &Net, role: &str) -> Self {
        let name = format!("{role}-{}.test", HOSTS.fetch_add(1, Ordering::SeqCst));
        let shared = Arc::new(SharedServer::default());
        lock(&net.0).insert(name.clone(), shared.clone());
        Self { name, shared }
    }

    pub fn url(&self) -> String {
        format!("https://{}/", self.name)
    }

    pub fn put(&self, path: &str, bytes: Vec<u8>) {
        self.shared.state().objects.insert(
            path.into(),
            Object {
                bytes: Arc::new(bytes),
                behavior: Behavior::Normal,
            },
        );
    }

    pub fn take(&self, path: &str) -> Vec<u8> {
        self.shared
            .state()
            .objects
            .remove(path)
            .unwrap()
            .bytes
            .as_ref()
            .clone()
    }

    pub fn behavior(&self, path: &str, behavior: Behavior) {
        self.shared.state().objects.get_mut(path).unwrap().behavior = behavior;
    }

    /// The arrival order of each request for `path` so far, keeping the log.
    #[allow(dead_code, reason = "used by some test targets only")]
    pub fn sequences(&self, path: &str) -> Vec<u64> {
        self.shared
            .state()
            .requests
            .iter()
            .filter(|request| request.path == path)
            .map(|request| request.sequence)
            .collect()
    }

    /// Every request so far, clearing the log.
    pub fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut self.shared.state().requests)
    }

    pub fn count(&self, path: &str) -> usize {
        self.shared
            .state()
            .requests
            .iter()
            .filter(|request| request.path == path)
            .count()
    }

    /// Wait until `expected` logged requests match. `assert_updating` runs
    /// between checks, to fail when the update stopped short.
    pub fn wait_for_requests(
        &self,
        expected: usize,
        matches: impl Fn(&Request) -> bool,
        assert_updating: impl FnMut(),
    ) -> usize {
        let count = |state: &ServerState| state.requests.iter().filter(|r| matches(r)).count();
        self.wait_until(|state| count(state) >= expected, assert_updating);
        count(&self.shared.state())
    }

    /// Wait until bodies of `path` have stopped at their gate `times` times in
    /// all. A body stops there only after the updater has written every byte
    /// before the gate to the blob's `.part` file.
    #[allow(dead_code, reason = "used by some test targets only")]
    pub fn wait_held(&self, path: &str, times: usize, assert_updating: impl FnMut()) {
        self.wait_until(
            |state| state.held.get(path).copied().unwrap_or_default() >= times,
            assert_updating,
        );
    }

    fn wait_until(&self, done: impl Fn(&ServerState) -> bool, mut assert_updating: impl FnMut()) {
        loop {
            let (state, _) = self
                .shared
                .changed
                .wait_timeout_while(self.shared.state(), POLL_INTERVAL, |state| !done(state))
                .unwrap();
            if done(&state) {
                return;
            }
            drop(state);
            assert_updating();
        }
    }

    /// The host becomes unreachable: every later request fails to connect.
    pub fn stop(&mut self) {
        self.shared.state().stopped = true;
    }
}

fn respond(server: &Arc<SharedServer>, request: ObjectRequest<'_>) -> Result<Response<Body>, HttpError> {
    let path = request.url.path().to_owned();
    let mut offset = usize::try_from(request.offset).ok().filter(|offset| *offset != 0);
    let object = {
        let mut state = server.state();
        if state.stopped {
            return Err(HttpError::Connection);
        }
        let object = state.objects.get(&path).cloned();
        state.requests.push(Request {
            sequence: SEQUENCE.fetch_add(1, Ordering::SeqCst),
            path: path.clone(),
            range: offset,
            no_cache: request.no_cache,
        });
        object
    };
    server.changed.notify_all();
    let Some(object) = object else {
        return Ok(response(
            404,
            &[("Retry-After", "0".into())],
            Body::builder().data(Vec::new()),
        ));
    };
    let length = object.bytes.len();
    match &object.behavior {
        Behavior::IgnoreRange => offset = None,
        Behavior::Gate(gate) => gate.wait(),
        Behavior::Chunked => {
            let body = Body::builder().reader(io::Cursor::new(object.bytes.as_ref().clone()));
            return Ok(response(200, &[], body));
        }
        _ => {}
    }
    let (status, headers, start) = match offset {
        Some(offset) if offset >= length => {
            return Ok(response(416, &[], Body::builder().data(Vec::new())));
        }
        Some(offset) => {
            let first = if matches!(object.behavior, Behavior::BadRange) {
                0
            } else {
                offset
            };
            let range = format!("bytes {first}-{}/{length}", length - 1);
            (206, vec![("Content-Range", range)], offset)
        }
        None => (200, Vec::new(), 0),
    };
    let body = if let Behavior::Gated { gate, first } = &object.behavior {
        Body::builder().reader(GatedBody {
            bytes: object.bytes.clone(),
            position: start,
            gate_at: start.saturating_add(*first).min(length),
            gate: Some(gate.clone()),
            server: server.clone(),
            path,
        })
    } else {
        Body::builder().data(object.bytes[start..].to_vec())
    };
    Ok(response(status, &headers, body))
}

fn response(status: u16, headers: &[(&str, String)], body: Body) -> Response<Body> {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers {
        builder = builder.header(*name, value);
    }
    builder.body(body).unwrap()
}

/// A body that stops at `gate_at` until its gate opens.
struct GatedBody {
    bytes: Arc<Vec<u8>>,
    position: usize,
    gate_at: usize,
    gate: Option<ResponseGate>,
    server: Arc<SharedServer>,
    path: String,
}

impl Read for GatedBody {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position == self.gate_at
            && let Some(gate) = self.gate.take()
        {
            *self.server.state().held.entry(self.path.clone()).or_default() += 1;
            self.server.changed.notify_all();
            gate.wait();
        }
        let end = if self.gate.is_some() {
            self.gate_at
        } else {
            self.bytes.len()
        };
        let available = &self.bytes[self.position..end];
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        self.position += count;
        Ok(count)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub fn partial_size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |metadata| metadata.len())
}

pub const FORMATS: &[u8] = br#"{"format":1,"kinds":{"texture":[1,1],"raw":[1,1]}}"#;
pub const VERSIONS: (&str, &str) = ("1.0.0", "1.0.0");
