#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
//! Headless launcher behaviour that needs a second process: the real
//! launcher binary, or this test binary as a second launcher instance.

use std::ffi::OsStr;
use std::fs;
use std::num::NonZeroUsize;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_launcher::ManualClock;
use cs_launcher::files::LauncherFiles;
use cs_launcher::instance::{OpenRequest, PrimaryInstance, Start, start};
use cs_launcher::realms::Launcher;
use cs_platform::paths::{BaseFolders, Paths, Platform};
use tempfile::TempDir;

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

/// Held while this multi-threaded test process forks. Until a child execs, it holds a copy of
/// every descriptor open here, another test's launcher.lock included, so that file's OS lock
/// outlives the other test's `drop`. Every spawn below holds this until the child has exec'd
/// (`spawn` returns then), and a test that drops its lock and takes it again holds it across
/// both, so no child of this process can still hold the lock between the two.
static FORKING: Mutex<()> = Mutex::new(());

fn forking() -> MutexGuard<'static, ()> {
    FORKING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn(command: &mut Command) -> Child {
    let _forking = forking();
    command.spawn().unwrap()
}

/// As `Command::output`, through [`spawn`].
fn output(command: &mut Command) -> Output {
    spawn(
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )
    .wait_with_output()
    .unwrap()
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

#[cfg(target_os = "linux")]
#[test]
fn lch_004_headless_launcher_creates_a_timestamped_log() {
    // The empty fixture never fetches realm content. A compiled build host would
    // still trigger a self-update, so this test only runs on builds without one.
    if option_env!("CS_BUILD_URL").is_some() || option_env!("CS_BUILD_KEYS").is_some() {
        return;
    }
    let temp = TempDir::new().unwrap();
    let output = output(
        Command::new(env!("CARGO_BIN_EXE_cs-launcher"))
            .arg("--headless")
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env("XDG_CACHE_HOME", temp.path().join("cache"))
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .env("XDG_DATA_HOME", temp.path().join("data")),
    );
    assert!(output.status.success(), "{output:?}");
    let logs = fs::read_dir(files(temp.path()).platform().logs())
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name();
            cs_platform::log::parse_log_file_name("launcher", name.to_str()?)
        })
        .collect::<Vec<_>>();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].1, NonZeroUsize::MIN);
}

#[cfg(target_os = "linux")]
#[test]
fn lch_004_launcher_flushes_startup_before_window_and_survives_kill() {
    use std::time::Instant;

    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    // A replacement waits for the old process's launcher.lock. Holding it
    // keeps the real binary at a known pre-window, pre-network startup step.
    let _primary = primary(files.clone());
    let mut child = spawn(
        Command::new(env!("CARGO_BIN_EXE_cs-launcher"))
            .arg("--headless")
            .env("CS_LAUNCHER_REPLACEMENT", "1")
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env("XDG_CACHE_HOME", temp.path().join("cache"))
            .env("XDG_STATE_HOME", temp.path().join("state"))
            .env("XDG_DATA_HOME", temp.path().join("data"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .stderr(Stdio::piped()),
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let live_log = loop {
        let found = fs::read_dir(files.platform().logs())
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "log"))
            .find_map(|path| {
                let text = fs::read_to_string(&path).ok()?;
                text.contains("waiting for the previous launcher to exit")
                    .then_some((path, text))
            });
        if found.is_some() || Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            break found;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let killed = child.kill();
    let output = child.wait_with_output().unwrap();
    let (path, before) = live_log.unwrap_or_else(|| panic!("missing startup log: {output:?}"));
    killed.unwrap();
    let first = before.lines().next().unwrap();
    assert!(first.contains("session started"), "{before}");
    assert!(first.contains("program=\"cs-launcher\""), "{first}");
    assert!(first.contains(env!("CARGO_PKG_VERSION")), "{first}");
    assert!(before.contains("launcher mode selected"));
    assert!(!before.contains("creating launcher window"));
    assert_eq!(fs::read_to_string(path).unwrap(), before);
}

const CHILD_ROOT: &str = "CS_LAUNCHER_HANDOFF_TEST_ROOT";

#[test]
fn handoff_child() {
    let Some(root) = std::env::var_os(CHILD_ROOT) else {
        return;
    };
    let root = Path::new(&root);
    for argument in [
        None,
        Some(OsStr::new("csrealm://operator.example.test/alpha")),
        Some(root.join("alpha.csrealm").as_os_str()),
    ] {
        let request = OpenRequest::from_argument(argument).unwrap();
        assert!(matches!(start(files(root), &request).unwrap(), Start::Forwarded));
    }
}

#[test]
fn os_lock_hands_off_link_file_and_focus_on_the_next_poll() {
    let temp = TempDir::new().unwrap();
    let files = files(temp.path());
    let mut instance = primary(files.clone());
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let clock = ManualClock::new();
    launcher
        .poll_open(&clock, |_, _| panic!("queue should be empty"))
        .unwrap();
    let output = output(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "handoff_child"])
            .env(CHILD_ROOT, temp.path()),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(fs::read_dir(files.handoffs()).unwrap().count(), 3);
    fs::write(files.handoffs().join(".temporary.tmp"), "pending").unwrap();
    clock.advance(Duration::from_millis(999));
    launcher
        .poll_open(&clock, |_, _| panic!("polled too soon"))
        .unwrap();
    clock.advance(Duration::from_millis(1));
    let mut received = Vec::new();
    launcher
        .poll_open(&clock, |_, request| received.push(request.unwrap()))
        .unwrap();
    assert_eq!(received.len(), 3);
    for request in [
        OpenRequest::Focus,
        OpenRequest::Link("csrealm://operator.example.test/alpha".into()),
        OpenRequest::File(temp.path().join("alpha.csrealm")),
    ] {
        assert!(received.contains(&request));
    }
    assert_eq!(fs::read_dir(files.handoffs()).unwrap().count(), 1);
    clock.advance(Duration::from_secs(1));
    launcher
        .poll_open(&clock, |_, _| panic!("request delivered twice"))
        .unwrap();
    drop(launcher);
    let _forking = forking();
    drop(instance);
    primary(files);
}
