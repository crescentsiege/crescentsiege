#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[allow(dead_code)]
mod support;

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use cs_launcher::ManualClock;
use cs_launcher::crash::{CrashDecision, CrashPost, CrashSendError, CrashTransport};
use cs_launcher::files::LauncherFiles;
use cs_launcher::http::HttpsClient;
use cs_launcher::instance::{OpenRequest, Start, is_replacement, start, start_replacement};
use cs_launcher::play::{ClientEvent, ClientProcess, ClientSpawner, SystemClientSpawner};
use cs_launcher::realms::{
    FetchRequest, FetchResponse, HttpClient, Launcher, RealmInput, RealmOperationError,
};
use cs_launcher::settings::OnPlay;
use cs_launcher::update::launcher::{BuildHost, Installation, SelfUpdate};
use cs_launcher::update::{UpdateAction, UpdateError};
use cs_pack_core::{AssetKind, Role, SecretKey};
use cs_platform::paths::{BaseFolders, Paths, Platform};
use semver::Version;
use url::Url;

use support::{Asset, Fixture, Host, blob_path, publish};

const CLIENT: &[u8] = br#"#!/bin/sh
set -eu
printf '%s\n' "$@" > "$PLAY_FIXTURE/args.partial"
cat "$PLAY_TOKEN" > "$PLAY_FIXTURE/client-token"
mv "$PLAY_FIXTURE/args.partial" "$PLAY_FIXTURE/args"
while [ -d "$PLAY_FIXTURE" ] && [ ! -f "$PLAY_FIXTURE/finish" ]; do sleep 0.01; done
if [ -n "$PLAY_REPORT" ]; then
    printf 'Fake crash report\nsecond line\n' > "$PLAY_REPORT"
fi
if [ "$PLAY_STATUS" = signal ]; then
    ulimit -c 0
    kill -SEGV $$
fi
exit "$PLAY_STATUS"
"#;
const REPORT: &str = "Fake crash report\nsecond line\n";

struct ScriptClient {
    control: tempfile::TempDir,
    token: PathBuf,
    report: Option<PathBuf>,
    status: &'static str,
}

impl ScriptClient {
    fn new(fixture: &Fixture, status: &'static str, report: bool) -> Self {
        let logs = fixture.files.platform().logs();
        fs::create_dir_all(logs).unwrap();
        Self {
            control: tempfile::tempdir_in(fixture.folder.path()).unwrap(),
            token: fixture.cache().launch_token(),
            report: report.then(|| logs.join("crash-20261203-123456.txt")),
            status,
        }
    }

    fn args(&self) -> Vec<String> {
        let args = self.control.path().join("args");
        wait_for(|| args.exists());
        fs::read_to_string(args)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn finish(&self) {
        fs::write(self.control.path().join("finish"), "").unwrap();
    }
}

impl ClientSpawner for ScriptClient {
    fn spawn(&self, command: &mut Command) -> io::Result<Box<dyn ClientProcess>> {
        command
            .env("PLAY_FIXTURE", self.control.path())
            .env("PLAY_TOKEN", &self.token)
            .env(
                "PLAY_REPORT",
                self.report.as_deref().unwrap_or_else(|| Path::new("")),
            )
            .env("PLAY_STATUS", self.status);
        SystemClientSpawner.spawn(command)
    }
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for fake client"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn exit(launcher: &mut Launcher<'_>) -> ClientEvent {
    let mut found = None;
    wait_for(|| {
        let mut events = launcher.poll_clients();
        if events.is_empty() {
            return false;
        }
        assert_eq!(events.len(), 1, "{events:?}");
        found = events.pop();
        true
    });
    found.unwrap()
}

fn prepare(fixture: &Fixture, launcher: &mut Launcher<'_>) {
    fixture.build_with_executable(1, "1.0.0", br#"{"format":1,"kinds":{}}"#, CLIENT);
    fixture.content(1, ("1.0.0", "1.0.0"), &[]);
    fixture.run(launcher).unwrap();
}

#[test]
fn t_lch_05_play_passes_private_random_token_and_portable_args_and_cleans_at_exit() {
    let mut fixture = Fixture::new();
    let install = fixture.folder.path().join("portable install");
    fs::create_dir(&install).unwrap();
    fs::write(install.join("portable.toml"), "").unwrap();
    fixture.files = LauncherFiles::new(
        Paths::resolve(&install.join("cs-launcher"), Platform::Linux, || {
            panic!("portable mode must use installation folders")
        })
        .unwrap(),
    );
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    let clock = ManualClock::at(Duration::from_secs(100));

    let token = fixture.cache().launch_token();
    fs::write(&token, "previous token").unwrap();
    fs::set_permissions(&token, fs::Permissions::from_mode(0o644)).unwrap();
    let mut previous = String::new();
    for _ in 0..2 {
        let script = ScriptClient::new(&fixture, "0", false);
        assert_eq!(
            launcher
                .play(&fixture.id, Some("en-US"), &script, clock.clone())
                .unwrap(),
            OnPlay::Minimise
        );
        let args = script.args();
        assert_eq!(args.len(), 8);
        let digits = &args[3];
        assert_eq!(
            args,
            [
                "--realm",
                fixture.id.as_str(),
                "--launch-token",
                digits,
                "--lang",
                "en-US",
                "--portable",
                install.to_str().unwrap(),
            ]
        );
        assert_eq!(digits.len(), 64);
        assert!(
            digits
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert_ne!(digits, &previous);
        assert_eq!(fs::read_to_string(&token).unwrap(), *digits);
        assert_eq!(
            fs::read_to_string(script.control.path().join("client-token")).unwrap(),
            *digits
        );
        assert_eq!(fs::metadata(&token).unwrap().permissions().mode() & 0o777, 0o600);
        script.finish();
        wait_for(|| !token.exists());
        assert!(
            matches!(exit(&mut launcher), ClientEvent::Exited { status, crash: Ok(None), .. } if status.success())
        );
        assert!(!launcher.is_running(&fixture.id));
        previous = digits.clone();
    }
}

#[test]
fn t_lch_03_closed_window_keeps_running_lock_and_token_expires_without_window_polling() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    let mut settings = launcher.settings().clone();
    settings.on_play = OnPlay::Close;
    launcher.save_settings(settings).unwrap();
    let clock = ManualClock::at(Duration::from_secs(200));
    launcher
        .poll_open(&clock, |_, _| panic!("initial queue is empty"))
        .unwrap();
    let script = ScriptClient::new(&fixture, "0", false);
    assert_eq!(
        launcher.play(&fixture.id, None, &script, clock.clone()).unwrap(),
        OnPlay::Close
    );
    assert_eq!(script.args().len(), 6);
    let blocked_state_dir = fixture.folder.path().join("blocked-state");
    fs::write(&blocked_state_dir, "unavailable log directory").unwrap();
    let secondary = Command::new(env!("CARGO_BIN_EXE_cs-launcher"))
        .arg("--headless")
        .env("XDG_CONFIG_HOME", fixture.folder.path().join("config"))
        .env("XDG_CACHE_HOME", fixture.folder.path().join("cache"))
        .env("XDG_STATE_HOME", blocked_state_dir)
        .env("XDG_DATA_HOME", fixture.folder.path().join("data"))
        .env_remove("APPIMAGE")
        .env_remove("CS_LAUNCHER_REPLACEMENT")
        .output()
        .unwrap();
    assert!(secondary.status.success(), "{secondary:?}");
    assert!(String::from_utf8_lossy(&secondary.stderr).contains("could not open launcher log file"));
    assert_eq!(fs::read_dir(fixture.files.handoffs()).unwrap().count(), 1);
    assert!(matches!(
        launcher.start_update(&fixture.id, UpdateAction::Start, launcher.settings().limits),
        Err(UpdateError::Realm(RealmOperationError::Running(_)))
    ));
    clock.advance(Duration::from_secs(1));
    let mut focused = false;
    launcher
        .poll_open(&clock, |primary, request| {
            assert_eq!(request.unwrap(), OpenRequest::Focus);
            assert!(primary.is_running(&fixture.id));
            focused = true;
        })
        .unwrap();
    assert!(focused);
    clock.advance(Duration::from_millis(58_999));
    std::thread::sleep(Duration::from_millis(30));
    assert!(fixture.cache().launch_token().is_file());
    clock.advance(Duration::from_millis(1));
    wait_for(|| !fixture.cache().launch_token().exists());
    assert!(launcher.is_running(&fixture.id));
    script.finish();
    assert!(matches!(exit(&mut launcher), ClientEvent::Exited { status, .. } if status.success()));
    drop(launcher);
    drop(instance);
    assert!(matches!(
        start(fixture.files.clone(), &OpenRequest::Focus).unwrap(),
        Start::Primary { .. }
    ));
}

#[test]
fn failed_client_spawn_removes_the_token() {
    struct Fail;
    impl ClientSpawner for Fail {
        fn spawn(&self, _: &mut Command) -> io::Result<Box<dyn ClientProcess>> {
            Err(io::Error::other("fake spawn error"))
        }
    }
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    assert!(
        launcher
            .play(&fixture.id, None, &Fail, ManualClock::new())
            .is_err()
    );
    assert!(!fixture.cache().launch_token().exists());
    assert!(!launcher.is_running(&fixture.id));
}

fn crash(
    launcher: &mut Launcher<'_>,
    fixture: &Fixture,
    status: &'static str,
    url: Option<&str>,
) -> CrashDecision {
    if let Some(url) = url {
        let path = fixture.realm_file(Some(&fixture.build_key.public_key()));
        let realm = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("crash_url = \"{url}\"\n{realm}")).unwrap();
        let change = launcher
            .propose_realm(RealmInput::File(&path), &mut HttpsClient::default())
            .unwrap();
        launcher.accept_realm(change).unwrap();
    }
    let logs = fixture.files.platform().logs();
    fs::create_dir_all(logs).unwrap();
    fs::write(logs.join("crash-99991231-235959.txt"), "stale and unseen").unwrap();
    let client = ScriptClient::new(fixture, status, true);
    let path = client.report.clone().unwrap();
    launcher
        .play(&fixture.id, None, &client, ManualClock::new())
        .unwrap();
    client.args();
    client.finish();
    let ClientEvent::Exited {
        status: exit_status,
        crash: Ok(Some(decision)),
        ..
    } = exit(launcher)
    else {
        panic!("expected a crash report decision");
    };
    if status == "signal" {
        use std::os::unix::process::ExitStatusExt;
        assert!(exit_status.signal().is_some());
    } else {
        assert_eq!(exit_status.code(), Some(101));
    }
    assert_eq!(decision.path(), path);
    assert_eq!(decision.contents(), REPORT);
    assert!(path.with_extension("txt.seen").is_file());
    assert_eq!(fs::read_to_string(path).unwrap(), REPORT);
    decision
}

struct Post {
    calls: usize,
    status: io::Result<u16>,
}

impl CrashTransport for Post {
    fn post(&mut self, request: CrashPost<'_>) -> io::Result<u16> {
        assert_eq!(request.url.as_str(), "https://realm.example.test/api/crashes");
        assert!(!request.allow_insecure_hosts);
        assert_eq!(request.body, REPORT.as_bytes());
        assert_eq!(request.content_type, "text/plain; charset=utf-8");
        assert_eq!(request.connect_timeout, Duration::from_secs(10));
        assert_eq!(request.idle_timeout, Duration::from_secs(30));
        self.calls += 1;
        self.status
            .as_ref()
            .copied()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))
    }
}

#[test]
fn lch_032_panic_offers_report_and_any_2xx_sends_it() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    let url = "https://realm.example.test/api/crashes";
    let mut decision = crash(&mut launcher, &fixture, "101", Some(url));
    let mut post = Post {
        calls: 0,
        status: Ok(204),
    };
    assert!(decision.can_send());
    decision.send(&mut post).unwrap();
    assert_eq!(post.calls, 1);
    assert!(decision.path().with_extension("txt.seen").is_file());
}

#[test]
fn lch_032_failed_post_tries_three_times_then_offers_only_saving() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    let url = "https://realm.example.test/api/crashes";
    let mut decision = crash(&mut launcher, &fixture, "101", Some(url));
    let mut post = Post {
        calls: 0,
        status: Ok(503),
    };
    assert!(matches!(
        decision.send(&mut post),
        Err(CrashSendError::Status(503))
    ));
    assert_eq!(post.calls, 3);
    assert!(!decision.can_send());
    assert!(matches!(decision.send(&mut post), Err(CrashSendError::SaveOnly)));
    assert_eq!(post.calls, 3);
    let copy = fixture.folder.path().join("Saved crash report.txt");
    decision.save(&copy).unwrap();
    assert_eq!(fs::read(copy).unwrap(), REPORT.as_bytes());
    assert!(decision.path().with_extension("txt.seen").is_file());
}

#[test]
fn lch_032_loopback_crash_url_sends_with_the_production_transport() {
    let fixture = Fixture::new();
    fixture.content.put("/crashes", Vec::new());
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    let url = format!("{}crashes", fixture.content.url());
    let mut decision = crash(&mut launcher, &fixture, "101", Some(&url));
    decision.send(&mut HttpsClient::default()).unwrap();
    let requests = fixture.content.requests();
    let uploads: Vec<_> = requests
        .iter()
        .filter(|request| request.path == "/crashes")
        .collect();
    assert_eq!(uploads.len(), 1);
    assert_eq!(uploads[0].headers["content-type"], "text/plain; charset=utf-8");
    assert_eq!(uploads[0].headers["content-length"], REPORT.len().to_string());
}

#[test]
fn lch_032_fatal_signal_without_crash_url_offers_save_and_marks_dismissed_report_seen() {
    let fixture = Fixture::new();
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    prepare(&fixture, &mut launcher);
    let decision = crash(&mut launcher, &fixture, "signal", None);
    assert!(!decision.can_send());
    let marker = decision.path().with_extension("txt.seen");
    drop(decision);
    assert!(marker.is_file());
}

fn installed_launcher(root: &Path, name: &str) -> PathBuf {
    let install = root.join("install");
    fs::create_dir_all(&install).unwrap();
    let path = install.join(name);
    fs::write(&path, b"old launcher").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn launcher_host(host: &Host, key: &SecretKey, binary: &[u8], appimage: &[u8]) -> BuildHost {
    publish(
        host,
        key,
        "builds",
        1,
        ("launcher.linux-x86-64", "0.2.0", None),
        ("1.4.0", "1.4.0"),
        &[
            Asset {
                id: "cs-launcher",
                kind: AssetKind::Raw,
                role: Role::Client,
                bytes: binary,
            },
            Asset {
                id: "cs-launcher.appimage",
                kind: AssetKind::Raw,
                role: Role::Client,
                bytes: appimage,
            },
        ],
    );
    BuildHost::new(Url::parse(&host.url()).unwrap(), vec![key.public_key()]).unwrap()
}

const REPLACEMENT: &[u8] = br#"#!/bin/sh
set -eu
export LAUNCHER_TEST_LINK="$1"
export LAUNCHER_TEST_ROOT="$2"
exec "$3" --exact replacement_entry --nocapture
"#;
const LINK: &str = "csrealm://realm.example.test/synthetic?ignored=true";

fn standard_files(root: &Path) -> LauncherFiles {
    LauncherFiles::new(
        Paths::resolve(&root.join("install/cs-launcher"), Platform::Linux, || {
            Ok(BaseFolders {
                config: root.join("config"),
                cache: root.join("cache"),
                state: root.join("state"),
                pictures: root.join("pictures"),
            })
        })
        .unwrap(),
    )
}

#[test]
fn replacement_entry() {
    let Some(root) = std::env::var_os("LAUNCHER_TEST_ROOT").map(PathBuf::from) else {
        return;
    };
    assert!(is_replacement());
    fs::write(root.join("waiting"), "").unwrap();
    let link = std::env::var_os("LAUNCHER_TEST_LINK").unwrap();
    let request = OpenRequest::from_argument(Some(&link)).unwrap();
    let Start::Primary {
        mut instance,
        initial: Some(initial),
    } = start_replacement(standard_files(&root), request).unwrap()
    else {
        panic!("replacement must acquire the launcher lock")
    };
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    struct RealmFetch<'a>(&'a Path, usize);
    impl HttpClient for RealmFetch<'_> {
        fn get(&mut self, request: FetchRequest<'_>) -> io::Result<FetchResponse> {
            assert_eq!(
                request.url.as_str(),
                "https://realm.example.test/synthetic.csrealm"
            );
            self.1 += 1;
            Ok(FetchResponse::Body(fs::read(self.0.join("synthetic.csrealm"))?))
        }
    }
    let mut http = RealmFetch(&root, 0);
    assert_eq!(initial, OpenRequest::Link(LINK.into()));
    let change = launcher
        .propose_realm(Option::<RealmInput<'_>>::from(&initial).unwrap(), &mut http)
        .unwrap();
    assert_eq!(change.id().as_str(), support::REALM);
    launcher
        .poll_open(&ManualClock::new(), |_, request| {
            panic!("duplicated link {request:?}")
        })
        .unwrap();
    assert_eq!(http.1, 1);
    fs::write(root.join("processed"), link.as_encoded_bytes()).unwrap();
}

#[test]
fn t_lch_03_signed_tarball_update_restarts_and_processes_link_once_after_lock() {
    let fixture = Fixture::new();
    let path = installed_launcher(fixture.folder.path(), "cs-launcher");
    let installation = Installation::resolve(&path, None).unwrap();
    let own_host = Host::new();
    let own_key = SecretKey::generate().unwrap();
    let host = launcher_host(&own_host, &own_key, REPLACEMENT, b"unused appimage");
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    let root = fixture.folder.path();
    let args = [
        LINK.into(),
        root.as_os_str().to_owned(),
        std::env::current_exe().unwrap().into_os_string(),
    ];
    assert!(matches!(
        launcher.check_self_update(Some(&host), &installation, &Version::new(0, 1, 0), &args).unwrap(),
        SelfUpdate::Restarted(version) if version == Version::new(0, 2, 0)
    ));
    assert_eq!(fs::read(&path).unwrap(), REPLACEMENT);
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(
        own_host.count(&blob_path(cs_pack_core::BlobHash::digest(b"unused appimage"))),
        0
    );
    assert_eq!(fixture.builds.count(support::RELEASE), 0);
    wait_for(|| root.join("waiting").exists());
    assert!(!root.join("processed").exists());
    assert!(!fixture.files.handoffs().exists());
    drop(launcher);
    drop(instance);
    wait_for(|| fs::read(root.join("processed")).is_ok_and(|bytes| bytes == LINK.as_bytes()));
    assert!(!fixture.files.handoffs().exists());
}

#[test]
fn t_lch_03_appimage_self_update_replaces_and_restarts_outer_image() {
    let fixture = Fixture::new();
    let mounted = installed_launcher(fixture.folder.path(), "mounted-launcher");
    let outer = installed_launcher(fixture.folder.path(), "Renamed launcher.AppImage");
    let installation = Installation::resolve(&mounted, Some(&outer)).unwrap();
    let host = Host::new();
    let script = b"#!/bin/sh\nprintf success > \"$1\"\n";
    let build = launcher_host(&host, &fixture.build_key, b"unused tarball", script);
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    let marker = fixture.folder.path().join("appimage-started");
    let args = [marker.clone().into_os_string()];
    assert!(matches!(
        launcher
            .check_self_update(Some(&build), &installation, &Version::new(0, 1, 0), &args)
            .unwrap(),
        SelfUpdate::Restarted(_)
    ));
    wait_for(|| fs::read(&marker).is_ok_and(|bytes| bytes == b"success"));
    assert_eq!(fs::read(outer).unwrap(), script);
    assert_eq!(fs::read(mounted).unwrap(), b"old launcher");
}

#[test]
fn t_lch_03_read_only_install_reports_available_update_and_plays() {
    let fixture = Fixture::new();
    let path = installed_launcher(fixture.folder.path(), "cs-launcher");
    let dir = path.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    // A privileged test runner can bypass mode bits. Use an actual read-only
    // filesystem for that case, with the same writable per-user paths.
    let target = if tempfile::tempfile_in(dir).is_ok() {
        Path::new("/sys/cs-launcher")
    } else {
        &path
    };
    let installation = Installation::resolve(target, None).unwrap();
    let own_host = Host::new();
    let host = launcher_host(&own_host, &fixture.build_key, REPLACEMENT, b"unused");
    let mut instance = fixture.instance();
    let mut launcher = fixture.open(&mut instance);
    let result = launcher
        .check_self_update(Some(&host), &installation, &Version::new(0, 1, 0), &[])
        .unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        result, SelfUpdate::InstallManually { version, error }
            if version == Version::new(0, 2, 0)
                && matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"old launcher");
    prepare(&fixture, &mut launcher);
    let script = ScriptClient::new(&fixture, "0", false);
    launcher
        .play(&fixture.id, None, &script, ManualClock::new())
        .unwrap();
    assert!(!script.args().is_empty());
    script.finish();
    assert!(matches!(exit(&mut launcher), ClientEvent::Exited { status, .. } if status.success()));
}

#[test]
fn launcher_update_ignores_non_newer_releases_and_rolls_back_failed_restart() {
    let fixture = Fixture::new();
    let path = installed_launcher(fixture.folder.path(), "cs-launcher");
    let installation = Installation::resolve(&path, None).unwrap();
    let server = Host::new();
    let host = launcher_host(&server, &fixture.build_key, b"invalid executable", b"unused");
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    let args: [OsString; 0] = [];
    assert!(matches!(
        launcher
            .check_self_update(None, &installation, &Version::new(0, 1, 0), &args)
            .unwrap(),
        SelfUpdate::Current
    ));
    assert_eq!(server.count(support::RELEASE), 0);
    assert!(matches!(
        launcher
            .check_self_update(Some(&host), &installation, &Version::new(0, 2, 0), &args)
            .unwrap(),
        SelfUpdate::Current
    ));
    assert_eq!(server.count(support::RELEASE), 1);
    assert!(
        launcher
            .check_self_update(Some(&host), &installation, &Version::new(0, 1, 0), &args)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), b"old launcher");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn launcher_update_rejects_a_release_signed_by_a_different_host_key() {
    let fixture = Fixture::new();
    let path = installed_launcher(fixture.folder.path(), "cs-launcher");
    let installation = Installation::resolve(&path, None).unwrap();
    let server = Host::new();
    launcher_host(&server, &fixture.build_key, REPLACEMENT, b"unused");
    let host = BuildHost::new(
        Url::parse(&server.url()).unwrap(),
        vec![fixture.content_key.public_key()],
    )
    .unwrap();
    let mut instance = fixture.instance();
    let launcher = fixture.open(&mut instance);
    assert!(matches!(
        launcher.check_self_update(Some(&host), &installation, &Version::new(0, 1, 0), &[]),
        Err(UpdateError::Signature(_))
    ));
    assert_eq!(server.count(support::SIGNATURE), 2);
    assert_eq!(fs::read(&path).unwrap(), b"old launcher");
}
