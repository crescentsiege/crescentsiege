use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_launcher::cache::RealmCache;
use cs_launcher::files::LauncherFiles;
use cs_launcher::http::HttpsClient;
use cs_launcher::instance::{OpenRequest, PrimaryInstance, Start, start};
use cs_launcher::realms::{Launcher, RealmInput};
use cs_launcher::update::{ReadyToPlay, UpdateAction, UpdateError};
use cs_pack_core::{
    AssetKind, BlobHash, BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder, RealmId,
    ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, TrustedKey, sign_release,
};
use cs_platform::paths::{BaseFolders, Paths, Platform};
use tempfile::TempDir;
use time::macros::datetime;

const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
pub const POLL_INTERVAL: Duration = Duration::from_millis(5);
pub const RELEASE: &str = "/channels/live.release";
pub const SIGNATURE: &str = "/channels/live.release.sig";
pub const REALM: &str = "test-realm";

pub struct Fixture {
    pub folder: TempDir,
    pub content: Host,
    pub builds: Host,
    pub content_key: SecretKey,
    pub build_key: SecretKey,
    pub files: LauncherFiles,
    pub id: RealmId,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_paths(TempDir::new().unwrap(), |root| {
            Paths::resolve(&root.join("install/cs-launcher"), Platform::Linux, || {
                Ok(BaseFolders {
                    config: root.join("config"),
                    cache: root.join("cache"),
                    state: root.join("state"),
                    pictures: root.join("pictures"),
                })
            })
            .unwrap()
        })
    }

    /// A fixture in `folder` whose launcher folders `paths` derives from that folder.
    pub fn with_paths(folder: TempDir, paths: impl FnOnce(&Path) -> Paths) -> Self {
        let paths = paths(folder.path());
        Self {
            folder,
            content: Host::new(),
            builds: Host::new(),
            content_key: SecretKey::generate().unwrap(),
            build_key: SecretKey::generate().unwrap(),
            files: LauncherFiles::new(paths),
            id: REALM.parse().unwrap(),
        }
    }

    pub fn instance(&self) -> PrimaryInstance {
        let Start::Primary { instance, .. } = start(self.files.clone(), &OpenRequest::Focus).unwrap() else {
            panic!("expected primary launcher");
        };
        instance
    }

    pub fn open<'a>(&self, instance: &'a mut PrimaryInstance) -> Launcher<'a> {
        let mut launcher = Launcher::open(instance, false).unwrap();
        if launcher.realms().is_empty() {
            self.accept(&mut launcher, &self.build_key.public_key());
        }
        launcher
    }

    pub fn accept(&self, launcher: &mut Launcher<'_>, build_key: &TrustedKey) {
        let file = self.realm_file(Some(build_key));
        let change = launcher
            .propose_realm(RealmInput::File(&file), &mut HttpsClient::default())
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

    pub fn build(&self, number: u64, version: &str, formats: &[u8]) -> Published {
        self.build_with_executable(
            number,
            version,
            formats,
            format!("synthetic executable {version}").as_bytes(),
        )
    }

    pub fn build_with_executable(
        &self,
        number: u64,
        version: &str,
        formats: &[u8],
        executable: &[u8],
    ) -> Published {
        let (platform, exe) = match std::env::consts::OS {
            "windows" => ("windows-x86-64", "bin/cs-client.exe"),
            "macos" => ("macos-aarch64", "bin/cs-client"),
            _ => ("linux-x86-64", "bin/cs-client"),
        };
        let assets = [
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
        ];
        publish(
            &self.builds,
            &self.build_key,
            "builds",
            number,
            (&format!("client.{platform}"), version, None),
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

/// Publish one signed release holding several packages, in order.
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

#[derive(Debug)]
pub struct Request {
    /// Arrival order over all hosts.
    pub sequence: u64,
    pub path: String,
    pub headers: HashMap<String, String>,
}

impl Request {
    pub fn offset(&self) -> Option<usize> {
        self.headers
            .get("range")?
            .strip_prefix("bytes=")?
            .strip_suffix('-')?
            .parse()
            .ok()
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
        *open.lock().unwrap() = true;
        changed.notify_all();
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.open();
    }
}

#[derive(Clone, Default)]
pub struct ResponseGate(Arc<(Mutex<bool>, Condvar)>);

impl ResponseGate {
    fn wait(&self) {
        let (open, changed) = self.0.as_ref();
        drop(changed.wait_while(open.lock().unwrap(), |open| !*open).unwrap());
    }
}

#[derive(Clone)]
pub enum Behavior {
    Normal,
    Gate(ResponseGate),
    Gated { gate: ResponseGate, first: usize },
    IgnoreRange,
    BadRange,
    Redirect(&'static str),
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
    stop: bool,
}

#[derive(Default)]
struct SharedServer {
    state: Mutex<ServerState>,
    request_arrived: Condvar,
}

pub struct Host {
    address: SocketAddr,
    shared: Arc<SharedServer>,
    worker: Option<JoinHandle<()>>,
}

impl Host {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let shared = Arc::new(SharedServer::default());
        let server = shared.clone();
        let worker = thread::spawn(move || {
            thread::scope(|scope| {
                for incoming in listener.incoming() {
                    if server.state.lock().unwrap().stop {
                        break;
                    }
                    let server = &server;
                    scope.spawn(move || {
                        let _result = respond(incoming.unwrap(), server);
                    });
                }
            });
        });
        Self {
            address,
            shared,
            worker: Some(worker),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}/", self.address)
    }

    pub fn put(&self, path: &str, bytes: Vec<u8>) {
        self.shared.state.lock().unwrap().objects.insert(
            path.into(),
            Object {
                bytes: Arc::new(bytes),
                behavior: Behavior::Normal,
            },
        );
    }

    pub fn take(&self, path: &str) -> Vec<u8> {
        self.shared
            .state
            .lock()
            .unwrap()
            .objects
            .remove(path)
            .unwrap()
            .bytes
            .as_ref()
            .clone()
    }

    pub fn behavior(&self, path: &str, behavior: Behavior) {
        self.shared
            .state
            .lock()
            .unwrap()
            .objects
            .get_mut(path)
            .unwrap()
            .behavior = behavior;
    }

    /// The arrival order of each request for `path` so far, keeping the log.
    #[allow(dead_code, reason = "used by some test targets only")]
    pub fn sequences(&self, path: &str) -> Vec<u64> {
        self.shared
            .state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|request| request.path == path)
            .map(|request| request.sequence)
            .collect()
    }

    pub fn requests(&self) -> Vec<Request> {
        std::mem::take(&mut self.shared.state.lock().unwrap().requests)
    }

    pub fn count(&self, path: &str) -> usize {
        self.shared
            .state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|request| request.path == path)
            .count()
    }

    pub fn wait_for_requests(
        &self,
        expected: usize,
        matches: impl Fn(&Request) -> bool,
        mut assert_updating: impl FnMut(),
    ) -> usize {
        let count = |state: &ServerState| state.requests.iter().filter(|r| matches(r)).count();
        loop {
            // Requests wake this wait directly. Check periodically for a worker
            // that has stopped before issuing the expected requests.
            let (state, _) = self
                .shared
                .request_arrived
                .wait_timeout_while(self.shared.state.lock().unwrap(), POLL_INTERVAL, |state| {
                    count(state) < expected
                })
                .unwrap();
            let received = count(&state);
            if received >= expected {
                return received;
            }
            drop(state);
            assert_updating();
        }
    }

    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.shared.state.lock().unwrap().stop = true;
            let _wake = TcpStream::connect(self.address);
            worker.join().unwrap();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop();
    }
}

fn respond(mut stream: TcpStream, server: &SharedServer) -> io::Result<()> {
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let Some(path) = line.split_ascii_whitespace().nth(1).map(str::to_owned) else {
        return Ok(());
    };
    let mut headers = HashMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let request = Request {
        sequence: SEQUENCE.fetch_add(1, Ordering::SeqCst),
        path,
        headers,
    };
    if let Some(length) = request
        .headers
        .get("content-length")
        .and_then(|length| length.parse::<u64>().ok())
    {
        io::copy(&mut reader.take(length), &mut io::sink())?;
    }
    let mut offset = request.offset();
    let object = {
        let mut state = server.state.lock().unwrap();
        let object = state.objects.get(&request.path).cloned();
        state.requests.push(request);
        object
    };
    server.request_arrived.notify_all();
    let Some(object) = object else {
        return write!(
            stream,
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nRetry-After: 0\r\nConnection: close\r\n\r\n"
        );
    };
    let length = object.bytes.len();
    match &object.behavior {
        Behavior::IgnoreRange => offset = None,
        Behavior::Gate(gate) => gate.wait(),
        Behavior::Redirect(target) => {
            return write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        Behavior::Chunked => {
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{length:x}\r\n"
            )?;
            stream.write_all(&object.bytes)?;
            return stream.write_all(b"\r\n0\r\n\r\n");
        }
        _ => {}
    }
    let bytes = if let Some(offset) = offset {
        if offset >= length {
            return write!(
                stream,
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        let start = if matches!(object.behavior, Behavior::BadRange) {
            0
        } else {
            offset
        };
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{}/{length}\r\n",
            length - 1
        )?;
        &object.bytes[offset..]
    } else {
        stream.write_all(b"HTTP/1.1 200 OK\r\n")?;
        &object.bytes
    };
    write!(
        stream,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )?;
    if let Behavior::Gated { gate, first } = &object.behavior {
        let (first, rest) = bytes.split_at((*first).min(bytes.len()));
        stream.write_all(first)?;
        gate.wait();
        stream.write_all(rest)
    } else {
        stream.write_all(bytes)
    }
}

pub fn partial_size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |metadata| metadata.len())
}

pub const FORMATS: &[u8] = br#"{"format":1,"kinds":{"texture":[1,1],"raw":[1,1]}}"#;
pub const VERSIONS: (&str, &str) = ("1.0.0", "1.0.0");
