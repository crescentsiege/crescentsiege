//! The start sequence: LCH-003 fresh-install file placement, LCH-020's chained
//! launcher, client and content updates, and LCH-010's Linux registration.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

#[allow(dead_code)]
mod support;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_launcher::desktop::{
    DESKTOP_FILE, DESKTOP_TOOL, DesktopRegistration, MIME_FILE, MIME_PACKAGE, MIME_TOOL, Refresh, Registered,
    Registration, desktop_entry,
};
use cs_launcher::files::LauncherFiles;
use cs_launcher::http::HttpsClient;
use cs_launcher::instance::{OpenRequest, Start, is_replacement};
use cs_launcher::realms::{Launcher, RealmInput};
use cs_launcher::startup::{self, Started, Startup};
use cs_launcher::update::launcher::{BuildHost, Installation, SelfUpdate};
use cs_launcher::update::{ReadyToPlay, UpdateAction};
use cs_pack_core::{AssetKind, BlobHash, Role, TrustedKey};
use cs_platform::paths::{BaseFolders, Paths, Platform};
use semver::Version;
use tempfile::TempDir;
use url::Url;

use support::{
    Asset, FORMATS, Fixture, Package, RELEASE, SIGNATURE, VERSIONS, blob_path, key_toml, publish_packages,
    texture,
};

fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Every file and symbolic link under `root`, relative to it. Folders are not listed.
fn tree(root: &Path) -> BTreeSet<PathBuf> {
    fn walk(root: &Path, dir: &Path, found: &mut BTreeSet<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                walk(root, &path, found);
            } else {
                found.insert(path.strip_prefix(root).unwrap().to_owned());
            }
        }
    }
    let mut found = BTreeSet::new();
    walk(root, root, &mut found);
    found
}

/// The number of launcher log files (SET-073 names) in `dir`.
fn launcher_logs(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name();
            cs_platform::log::parse_log_file_name("launcher", name.to_str()?)
        })
        .count()
}

/// A folder under the target directory, so the launcher binary can be hard-linked into it.
fn target_temp() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// Install the real launcher at `path`. `current_exe` then reports `path`.
fn install_binary(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let binary = env!("CARGO_BIN_EXE_cs-launcher");
    if fs::hard_link(binary, path).is_err() {
        fs::copy(binary, path).unwrap();
    }
}

/// Run the real launcher headless with only `HOME` (and the given overrides)
/// locating the user's folders.
fn run_binary(exe: &Path, home: &Path, cwd: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(exe);
    command
        .arg("--headless")
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env_remove("APPIMAGE")
        .env_remove("CS_LAUNCHER_REPLACEMENT")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET");
    for variable in [
        "XDG_CONFIG_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_PICTURES_DIR",
    ] {
        command.env_remove(variable);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    output
}

/// A compiled build host makes the real binary try a self-update, which these
/// fresh-install runs do not serve.
fn binary_has_no_build_host() -> bool {
    option_env!("CS_BUILD_URL").is_none() && option_env!("CS_BUILD_KEYS").is_none()
}

/// PLAT-030's Linux folders for a user whose only setting is `HOME`.
fn home_paths(exe: &Path, home: &Path) -> Paths {
    Paths::resolve(exe, Platform::Linux, || {
        Ok(BaseFolders {
            config: home.join(".config"),
            cache: home.join(".cache"),
            state: home.join(".local/state"),
            pictures: home.join("Pictures"),
        })
    })
    .unwrap()
}

fn primary(
    files: LauncherFiles,
    request: OpenRequest,
    replacement: bool,
) -> (cs_launcher::instance::PrimaryInstance, Option<OpenRequest>) {
    match startup::acquire(files, request, replacement).unwrap() {
        Start::Primary { instance, initial } => (instance, initial),
        Start::Forwarded => panic!("expected the primary launcher"),
    }
}

fn file_url(path: &Path) -> String {
    Url::from_file_path(path).unwrap().to_string()
}

/// The in-process half of a start: the startup path the binary uses, then
/// adding the realm and updating it from local hosts.
fn first_start_in_process(fixture: &Fixture, exe: &Path, desktop: &DesktopRegistration) -> ReadyToPlay {
    let realm = fixture.realm_file(Some(&fixture.build_key.public_key()));
    let request = OpenRequest::from_argument(Some(file_url(&realm).as_ref())).unwrap();
    assert_eq!(request, OpenRequest::File(realm.clone()));
    let (mut instance, initial) = primary(fixture.files.clone(), request, false);
    let mut launcher = Launcher::open(&mut instance, false).unwrap();
    let installation = Installation::resolve(exe, None);
    let started = Startup {
        build_host: None,
        installation: &installation,
        version: &Version::new(0, 1, 0),
        arguments: &[],
        replacement: false,
        desktop: Some(desktop),
    }
    .run(&launcher);
    assert!(matches!(started.self_update, Ok(SelfUpdate::Current)));
    started.registration.wait();
    assert!(launcher.refresh_at_start(&mut HttpsClient::default()).is_empty());
    let initial = initial.unwrap();
    let change = launcher
        .propose_realm(
            Option::<RealmInput<'_>>::from(&initial).unwrap(),
            &mut HttpsClient::default(),
        )
        .unwrap();
    launcher.accept_realm(change).unwrap();
    fixture.build(1, "1.0.0", FORMATS);
    fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", b"content")]);
    fixture.run(&mut launcher).unwrap()
}

#[test]
fn lch_003_fresh_install_writes_only_to_the_per_user_folders() {
    if !binary_has_no_build_host() {
        return;
    }
    let fixture = Fixture::with_paths(target_temp(), |root| {
        home_paths(&root.join("install/cs-launcher"), &root.join("home"))
    });
    let root = fixture.folder.path();
    let home = root.join("home");
    let exe = root.join("install/cs-launcher");
    let cwd = root.join("cwd");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    install_binary(&exe);

    // Counting stand-ins for the update tools keep the data home deterministic.
    let (desktop_tool, mime_tool) = tools(root, 0);

    // The real program's first start finds the folders from HOME alone.
    run_binary(&exe, &home, &cwd, &[], &[("PATH", &root.join("bin"))]);
    assert_eq!(launcher_logs(&home.join(".local/state/crescentsiege/logs")), 1);
    assert!(home.join(".config/crescentsiege/launcher.lock").is_file());
    let data = home.join(".local/share");
    wait_for("both update tools", || {
        tool_runs(&desktop_tool).len() == 1 && tool_runs(&mime_tool).len() == 1
    });

    // The same user's next start adds a realm and installs its client and
    // content. Its registration files are unchanged, so it runs no tool.
    let desktop = DesktopRegistration::new(&data, &desktop_tool, &mime_tool);
    let ready = first_start_in_process(&fixture, &exe, &desktop);
    assert_eq!(
        tool_runs(&desktop_tool),
        [data.join("applications").display().to_string()]
    );
    assert_eq!(tool_runs(&mime_tool), [data.join("mime").display().to_string()]);
    assert!(
        ready
            .client
            .executable
            .starts_with(home.join(".cache/crescentsiege/_builds"))
    );

    let written = tree(root);
    let inputs = BTreeSet::from([
        PathBuf::from("install/cs-launcher"),
        PathBuf::from("synthetic.csrealm"),
    ]);
    let allowed = [
        ".config/crescentsiege",
        ".cache/crescentsiege",
        ".local/state/crescentsiege/logs",
        // LCH-010's registration, the only files outside PLAT-030's folders.
        ".local/share/applications/crescentsiege-launcher.desktop",
        ".local/share/mime/packages/crescentsiege-launcher.xml",
    ];
    let stray: Vec<_> = written
        .iter()
        .filter(|path| !inputs.contains(*path) && !path.starts_with("bin"))
        .filter(|path| {
            !allowed
                .iter()
                .any(|folder| path.starts_with(Path::new("home").join(folder)))
        })
        .collect();
    assert!(
        stray.is_empty(),
        "written outside the per-user folders: {stray:?}"
    );
    assert_eq!(
        tree(&root.join("install")),
        BTreeSet::from([PathBuf::from("cs-launcher")])
    );
    assert!(tree(&cwd).is_empty());
    assert_eq!(
        tree(&data),
        BTreeSet::from([
            PathBuf::from("applications").join(DESKTOP_FILE),
            PathBuf::from("mime/packages").join(MIME_FILE),
        ])
    );

    for expected in [
        ".config/crescentsiege/launcher.toml",
        ".config/crescentsiege/test-realm/realm.csrealm",
        ".cache/crescentsiege/test-realm/current",
        ".cache/crescentsiege/test-realm/history.json",
        ".cache/crescentsiege/test-realm/releases/live-1.release",
        ".cache/crescentsiege/test-realm/releases/live-1.release.sig",
    ] {
        assert!(home.join(expected).is_file(), "missing {expected}");
    }
    let settings = fs::read_to_string(home.join(".config/crescentsiege/launcher.toml")).unwrap();
    assert!(
        settings.contains("[[realm]]") && settings.contains("id = \"test-realm\""),
        "{settings}"
    );
    assert!(home.join(".cache/crescentsiege/test-realm/blobs").is_dir());
}

#[test]
fn lch_003_portable_mode_keeps_every_file_beside_the_launcher() {
    if !binary_has_no_build_host() {
        return;
    }
    let fixture = Fixture::with_paths(target_temp(), |root| {
        let exe = root.join("install/cs-launcher");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(root.join("install/portable.toml"), "").unwrap();
        Paths::resolve(&exe, Platform::Linux, || {
            Err(io::Error::other("portable mode must not use the OS folders"))
        })
        .unwrap()
    });
    assert!(fixture.files.platform().is_portable());
    let root = fixture.folder.path();
    let home = root.join("home");
    let exe = root.join("install/cs-launcher");
    let cwd = root.join("cwd");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    install_binary(&exe);

    let (desktop_tool, mime_tool) = tools(root, 0);
    run_binary(&exe, &home, &cwd, &[], &[("PATH", &root.join("bin"))]);
    assert!(root.join("install/settings/launcher.lock").is_file());
    assert_eq!(launcher_logs(&root.join("install/logs")), 1);

    let desktop = DesktopRegistration::new(home.join(".local/share"), &desktop_tool, &mime_tool);
    let ready = first_start_in_process(&fixture, &exe, &desktop);
    assert!(
        ready
            .client
            .executable
            .starts_with(root.join("install/cache/_builds"))
    );

    let inputs = [
        Path::new("install/cs-launcher"),
        Path::new("install/portable.toml"),
        Path::new("synthetic.csrealm"),
    ];
    let stray: Vec<_> = tree(root)
        .into_iter()
        .filter(|path| !inputs.contains(&path.as_path()) && !path.starts_with("bin"))
        .filter(|path| {
            !["settings", "cache", "logs"]
                .iter()
                .any(|folder| path.starts_with(Path::new("install").join(folder)))
        })
        .collect();
    assert!(
        stray.is_empty(),
        "written outside the portable folders: {stray:?}"
    );
    assert!(tree(&home).is_empty(), "portable mode wrote to the home folder");
    assert!(tool_runs(&desktop_tool).is_empty() && tool_runs(&mime_tool).is_empty());
    assert!(tree(&cwd).is_empty());
    assert!(root.join("install/settings/launcher.toml").is_file());
    assert!(root.join("install/settings/test-realm/realm.csrealm").is_file());
    assert!(root.join("install/cache/test-realm/current").is_file());
}

// LCH-020: one start that chains all three updates.

/// The new launcher: the test binary's `chain_replacement_entry`, as a
/// tarball executable started with the predecessor's arguments.
const CHAIN_LAUNCHER: &[u8] = br#"#!/bin/sh
set -eu
export LAUNCHER_CHAIN_ROOT="$1"
export LAUNCHER_CHAIN_HOST="$2"
export LAUNCHER_CHAIN_KEY="$3"
exec "$4" --exact chain_replacement_entry --nocapture
"#;
const CLIENT: &[u8] = b"synthetic client 1.0.0";
const TEXTURE: &[u8] = b"synthetic texture";
/// Only the client build's `formats.json` admits the content's textures.
const CLIENT_FORMATS: &[u8] = br#"{"format":1,"kinds":{"texture":[1,1]}}"#;

/// Both hosts' paths, as the original and the restarted launcher derive them.
fn chain_files(root: &Path) -> LauncherFiles {
    LauncherFiles::new(home_paths(&root.join("install/cs-launcher"), &root.join("home")))
}

fn default_build_host(url: &str, key: &TrustedKey) -> cs_pack_core::realm::BuildHost {
    cs_pack_core::realm::BuildHost::from_toml(url, &format!("[{}]", key_toml(key)), false).unwrap()
}

/// Writes `failed` if the restarted launcher stops before reporting.
struct Outcome(PathBuf);

impl Drop for Outcome {
    fn drop(&mut self) {
        if !self.0.exists() {
            let _ = fs::write(&self.0, "failed");
        }
    }
}

#[test]
fn chain_replacement_entry() {
    let Some(root) = std::env::var_os("LAUNCHER_CHAIN_ROOT").map(PathBuf::from) else {
        return;
    };
    let outcome = Outcome(root.join("outcome"));
    assert!(is_replacement());
    let url = std::env::var("LAUNCHER_CHAIN_HOST").unwrap();
    let key = TrustedKey::from_bytes(
        STANDARD
            .decode(std::env::var("LAUNCHER_CHAIN_KEY").unwrap())
            .unwrap()
            .try_into()
            .unwrap(),
    )
    .unwrap();
    fs::write(root.join("waiting"), "").unwrap();
    let (mut instance, _) = primary(chain_files(&root), OpenRequest::Focus, true);
    fs::write(root.join("locked"), "").unwrap();
    let mut launcher =
        Launcher::open_with_build_host(&mut instance, false, Some(default_build_host(&url, &key))).unwrap();
    let own_host = BuildHost::new(Url::parse(&url).unwrap(), vec![key]).unwrap();
    let installation = Installation::resolve(&root.join("install/cs-launcher"), None);
    let desktop = DesktopRegistration::new(root.join("home/.local/share"), "/bin/true", "/bin/true");
    let started = Startup {
        build_host: Some(&own_host),
        installation: &installation,
        // The program this process stands for is the update's version.
        version: &Version::new(0, 2, 0),
        arguments: &[],
        replacement: true,
        desktop: Some(&desktop),
    }
    .run(&launcher);
    assert!(
        matches!(started.self_update, Ok(SelfUpdate::Current)),
        "{:?}",
        started.self_update
    );
    assert!(matches!(
        started.registration,
        Registered::Done(Registration {
            entry: Refresh::Written(Some(_)),
            mime: Refresh::Written(Some(_)),
        })
    ));
    started.registration.wait();
    let realm = launcher.realms()[0].id.clone();
    let limits = launcher.settings().limits;
    let ready = launcher
        .start_update(&realm, UpdateAction::Start, limits)
        .unwrap()
        .wait()
        .unwrap();
    fs::write(
        &outcome.0,
        format!(
            "{} {} {}",
            ready.client.version,
            ready.content.release,
            ready.client.executable.display()
        ),
    )
    .unwrap();
}

#[test]
fn t_lch_03_one_start_updates_launcher_then_client_then_content() {
    let fixture = Fixture::with_paths(TempDir::new().unwrap(), |root| {
        chain_files(root).platform().clone()
    });
    let root = fixture.folder.path();
    let exe = root.join("install/cs-launcher");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"old launcher").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

    // The launcher's own host serves the launcher and the client build in one
    // release (LCH-002); the realm names no build host of its own.
    let own = &fixture.builds;
    let key = &fixture.build_key;
    let (platform, client_exe) = ("linux-x86-64", "bin/cs-client");
    let launcher_assets = [
        Asset {
            id: "cs-launcher",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: CHAIN_LAUNCHER,
        },
        Asset {
            id: "cs-launcher.appimage",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: b"unused appimage",
        },
    ];
    let client_assets = [
        Asset {
            id: client_exe,
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: CLIENT,
        },
        Asset {
            id: "formats.json",
            kind: AssetKind::Raw,
            role: Role::Client,
            bytes: CLIENT_FORMATS,
        },
    ];
    let launcher_name = format!("launcher.{platform}");
    let client_name = format!("client.{platform}");
    let published = publish_packages(
        own,
        key,
        "builds",
        1,
        &[
            Package {
                name: &launcher_name,
                version: "0.2.0",
                profile_api: None,
                assets: &launcher_assets,
            },
            Package {
                name: &client_name,
                version: "1.0.0",
                profile_api: None,
                assets: &client_assets,
            },
        ],
        ("1.0.0", "1.0.0"),
    );
    let launcher_blob = blob_path(published[0].assets["cs-launcher"]);
    let client_blob = blob_path(published[1].assets[client_exe]);
    let client_manifest = blob_path(published[1].manifest);
    // The content needs that client: its minimum version and its texture format.
    let content = fixture.content(1, VERSIONS, &[texture("textures/one.ktx2", TEXTURE)]);
    let texture_blob = blob_path(content.assets["textures/one.ktx2"]);

    let own_url = own.url();
    let (mut instance, _) = primary(fixture.files.clone(), OpenRequest::Focus, false);
    let mut launcher = Launcher::open_with_build_host(
        &mut instance,
        false,
        Some(default_build_host(&own_url, &key.public_key())),
    )
    .unwrap();
    let realm_file = fixture.realm_file(None);
    let change = launcher
        .propose_realm(RealmInput::File(&realm_file), &mut HttpsClient::default())
        .unwrap();
    launcher.accept_realm(change).unwrap();

    // (1) The old launcher finds, verifies and swaps in the new one, and restarts it.
    let own_host = BuildHost::new(Url::parse(&own_url).unwrap(), vec![key.public_key()]).unwrap();
    let installation = Installation::resolve(&exe, None);
    let arguments: [OsString; 4] = [
        root.as_os_str().to_owned(),
        own_url.clone().into(),
        STANDARD.encode(key.public_key().as_bytes()).into(),
        std::env::current_exe().unwrap().into_os_string(),
    ];
    let desktop = DesktopRegistration::new(root.join("home/.local/share"), "/bin/true", "/bin/true");
    let Started {
        self_update,
        registration,
    } = Startup {
        build_host: Some(&own_host),
        installation: &installation,
        version: &Version::new(0, 1, 0),
        arguments: &arguments,
        replacement: false,
        desktop: Some(&desktop),
    }
    .run(&launcher);
    assert!(
        matches!(&self_update, Ok(SelfUpdate::Restarted(version)) if *version == Version::new(0, 2, 0)),
        "{self_update:?}"
    );
    assert!(
        matches!(registration, Registered::Skipped),
        "a restarting launcher leaves registration to its replacement"
    );
    assert_eq!(fs::read(&exe).unwrap(), CHAIN_LAUNCHER);
    assert_eq!(fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(own.count(&launcher_blob), 1);

    // The new program waits for the old one's lock; nothing of steps 2 and 3 has run.
    wait_for("the restarted launcher", || root.join("waiting").exists());
    std::thread::sleep(Duration::from_millis(100));
    assert!(!root.join("locked").exists());
    assert_eq!(own.count(RELEASE), 1);
    assert_eq!(own.count(&client_manifest), 0);
    assert_eq!(fixture.content.count(RELEASE), 0);
    let swapped = own.sequences(&launcher_blob)[0];
    drop(launcher);
    drop(instance);

    // (2) and (3) The restarted launcher updates the client build, then the content.
    let outcome = root.join("outcome");
    wait_for("the restarted launcher's update", || outcome.exists());
    let outcome = fs::read_to_string(outcome).unwrap();
    let builds = fixture.files.builds();
    let host_folder = &BlobHash::digest(own_url.as_bytes()).to_string()[..16];
    let client_package = builds.join(host_folder).join(&client_name);
    let installed = client_package.join("1.0.0").join(client_exe);
    assert_eq!(outcome, format!("1.0.0 1 {}", installed.display()));

    // The restarted launcher's own check found itself current, then the realm's
    // release named the client build, which was fetched before the content.
    let own_releases = own.sequences(RELEASE);
    assert_eq!(
        own_releases.len(),
        3,
        "launcher check, restarted check, client build"
    );
    let content_release = fixture.content.sequences(RELEASE);
    assert_eq!(content_release.len(), 1);
    assert!(swapped < own_releases[1]);
    assert!(own_releases[1] < content_release[0]);
    assert!(content_release[0] < own_releases[2]);
    assert!(own_releases[2] < own.sequences(&client_manifest)[0]);
    assert_eq!(own.count(&client_blob), 1);
    assert_eq!(fixture.content.count(&texture_blob), 1);
    assert_eq!(own.count(SIGNATURE), 3);

    // Final state: the new launcher in place with nothing left beside it, the
    // client installed and current, then the content current.
    assert_eq!(fs::read(&exe).unwrap(), CHAIN_LAUNCHER);
    assert_eq!(fs::read_dir(exe.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(fs::read(&installed).unwrap(), CLIENT);
    assert_eq!(
        fs::read_to_string(client_package.join("current")).unwrap(),
        "1.0.0\n"
    );
    let cache = fixture.cache();
    assert_eq!(fs::read_to_string(cache.current()).unwrap(), "live 1\n");
    assert!(cache.blob(content.assets["textures/one.ktx2"]).is_file());
    let client_current = fs::metadata(client_package.join("current"))
        .unwrap()
        .modified()
        .unwrap();
    let content_current = fs::metadata(cache.current()).unwrap().modified().unwrap();
    assert!(client_current <= content_current);
    assert_eq!(
        fs::read_to_string(builds.join(host_folder).join(&launcher_name).join("current")).unwrap(),
        "live 1\n"
    );
    // The restarted launcher registered its own path (LCH-010).
    assert_eq!(
        fs::read_to_string(desktop.entry_path()).unwrap(),
        desktop_entry(&exe).unwrap()
    );
}

// LCH-010: Linux registration (Q-1526).

fn standard_files(root: &Path) -> LauncherFiles {
    LauncherFiles::new(home_paths(&root.join("install/cs-launcher"), &root.join("home")))
}

/// A stand-in for the update tool `name` in `<root>/bin`: it appends its
/// arguments to `<tool>.args` and exits with `status`.
fn tool(root: &Path, name: &str, status: u8) -> PathBuf {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let path = bin.join(name);
    let mut log = path.clone().into_os_string();
    log.push(".args");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"{}\"\nexit {status}\n",
        Path::new(&log).display()
    );
    // A child shell writes the script. A descriptor the test process held for
    // writing could be copied into a child that another test thread is forking,
    // and executing the script would then fail with "text file busy".
    let written = Command::new("/bin/sh")
        .args(["-c", "printf '%s' \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(&path)
        .arg(script)
        .status()
        .unwrap();
    assert!(written.success());
    path
}

/// Stand-ins for `update-desktop-database` and `update-mime-database`.
fn tools(root: &Path, status: u8) -> (PathBuf, PathBuf) {
    (tool(root, DESKTOP_TOOL, status), tool(root, MIME_TOOL, status))
}

/// The folder argument of each run of a stand-in tool so far.
fn tool_runs(tool: &Path) -> Vec<String> {
    let mut log = tool.as_os_str().to_owned();
    log.push(".args");
    fs::read_to_string(log)
        .map(|runs| runs.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// A file's identity and modification time: an atomic rewrite changes both.
fn stamp(path: &Path) -> (u64, std::time::SystemTime) {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path).unwrap();
    (metadata.ino(), metadata.modified().unwrap())
}

/// Wait for each update tool a start ran; returns which files it rewrote.
fn rewritten(started: Started) -> (bool, bool) {
    let Registered::Done(Registration { entry, mime }) = &started.registration else {
        panic!("expected a registration: {:?}", started.registration);
    };
    let written = |refresh: &Refresh| match refresh {
        Refresh::Written(_) => true,
        Refresh::Unchanged => false,
        Refresh::Failed => panic!("registration file not written"),
    };
    let result = (written(entry), written(mime));
    started.registration.wait();
    result
}

/// One primary start. A second start in the same process waits for the lock
/// (as a replacement does): a child that another test thread is forking can
/// briefly hold a copy of the previous start's lock descriptor until it execs.
fn start_once(files: &LauncherFiles, exe: &Path, desktop: &DesktopRegistration) -> Started {
    let (mut instance, _) = primary(files.clone(), OpenRequest::Focus, true);
    let launcher = Launcher::open(&mut instance, false).unwrap();
    let installation = Installation::resolve(exe, None);
    let started = Startup {
        build_host: None,
        installation: &installation,
        version: &Version::new(0, 1, 0),
        arguments: &[],
        replacement: false,
        desktop: Some(desktop),
    }
    .run(&launcher);
    assert!(matches!(started.self_update, Ok(SelfUpdate::Current)));
    started
}

fn validate_desktop_entry(entry: &Path) {
    // Checked only where desktop-file-utils is installed.
    if let Ok(output) = Command::new("desktop-file-validate").arg(entry).output() {
        assert!(output.status.success() && output.stdout.is_empty(), "{output:?}");
    }
}

#[test]
fn lch_010_start_writes_desktop_entry_and_mime_package_and_runs_both_tools() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let files = standard_files(root);
    let data = root.join("data");
    let (desktop_tool, mime_tool) = tools(root, 0);
    let desktop = DesktopRegistration::new(&data, &desktop_tool, &mime_tool);
    let exe = root.join("install/cs-launcher");

    assert_eq!(rewritten(start_once(&files, &exe, &desktop)), (true, true));

    let entry = data.join("applications/crescentsiege-launcher.desktop");
    assert_eq!(desktop.entry_path(), entry);
    let text = fs::read_to_string(&entry).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines[0], "[Desktop Entry]");
    for expected in [
        "Type=Application",
        "Name=Crescent Siege",
        "Categories=Game;",
        &format!("Exec=\"{}\" %u", exe.display()),
        "MimeType=x-scheme-handler/csrealm;application/x-csrealm;",
        "Terminal=false",
    ] {
        assert!(lines.contains(&expected), "missing {expected:?} in {text}");
    }
    // No icon file ships beside the launcher.
    assert!(!lines.iter().any(|line| line.starts_with("Icon=")));
    validate_desktop_entry(&entry);

    let package = data.join("mime/packages/crescentsiege-launcher.xml");
    assert_eq!(desktop.mime_path(), package);
    let xml = fs::read_to_string(&package).unwrap();
    assert_eq!(xml, MIME_PACKAGE);
    let document = roxmltree::Document::parse(&xml).unwrap();
    const NAMESPACE: &str = "http://www.freedesktop.org/standards/shared-mime-info";
    let info = document.root_element();
    assert_eq!(info.tag_name().name(), "mime-info");
    assert_eq!(info.tag_name().namespace(), Some(NAMESPACE));
    let types: Vec<_> = info.children().filter(roxmltree::Node::is_element).collect();
    assert_eq!(types.len(), 1);
    let mime_type = types[0];
    assert_eq!(mime_type.tag_name().name(), "mime-type");
    assert_eq!(mime_type.tag_name().namespace(), Some(NAMESPACE));
    assert_eq!(mime_type.attribute("type"), Some("application/x-csrealm"));
    let child = |name: &str| {
        mime_type
            .children()
            .find(|node| node.tag_name().name() == name && node.tag_name().namespace() == Some(NAMESPACE))
            .unwrap()
    };
    assert_eq!(child("glob").attribute("pattern"), Some("*.csrealm"));
    assert_eq!(child("comment").text(), Some("Crescent Siege realm"));

    // Each tool ran once, on its own folder: `mime`, not `mime/packages`.
    assert_eq!(
        tool_runs(&desktop_tool),
        [data.join("applications").display().to_string()]
    );
    assert_eq!(tool_runs(&mime_tool), [data.join("mime").display().to_string()]);

    // Where shared-mime-info is installed, its tool accepts the package.
    let database = root.join("real/mime");
    fs::create_dir_all(database.join("packages")).unwrap();
    fs::copy(&package, database.join("packages").join(MIME_FILE)).unwrap();
    if let Ok(status) = Command::new("update-mime-database").arg(&database).status() {
        assert!(status.success());
        let globs = fs::read_to_string(database.join("globs2")).unwrap();
        assert!(
            globs
                .lines()
                .any(|line| line.ends_with(":application/x-csrealm:*.csrealm")),
            "{globs}"
        );
    }
}

#[test]
fn lch_010_unchanged_start_rewrites_nothing_and_runs_no_tool() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let files = standard_files(root);
    let (desktop_tool, mime_tool) = tools(root, 0);
    let desktop = DesktopRegistration::new(root.join("data"), &desktop_tool, &mime_tool);
    let exe = root.join("install/cs-launcher");

    assert_eq!(rewritten(start_once(&files, &exe, &desktop)), (true, true));
    let entry = stamp(&desktop.entry_path());
    let package = stamp(&desktop.mime_path());
    // Coarse file system clocks could hide a rewrite within the same tick.
    std::thread::sleep(Duration::from_millis(20));

    assert_eq!(rewritten(start_once(&files, &exe, &desktop)), (false, false));
    assert_eq!(stamp(&desktop.entry_path()), entry);
    assert_eq!(stamp(&desktop.mime_path()), package);
    assert_eq!(tool_runs(&desktop_tool).len(), 1);
    assert_eq!(tool_runs(&mime_tool).len(), 1);
}

#[test]
fn lch_010_moved_executable_rewrites_only_the_desktop_entry() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let files = standard_files(root);
    let (desktop_tool, mime_tool) = tools(root, 0);
    let desktop = DesktopRegistration::new(root.join("data"), &desktop_tool, &mime_tool);
    assert_eq!(
        rewritten(start_once(&files, &root.join("install/cs-launcher"), &desktop)),
        (true, true)
    );
    let package = stamp(&desktop.mime_path());
    std::thread::sleep(Duration::from_millis(20));

    // A moved launcher, here into a folder whose name needs quoting.
    let moved = root.join("Games/Crescent $iege \"100%\"/cs-launcher");
    assert_eq!(rewritten(start_once(&files, &moved, &desktop)), (true, false));
    let text = fs::read_to_string(desktop.entry_path()).unwrap();
    assert_eq!(text, desktop_entry(&moved).unwrap());
    let exec = text.lines().find(|line| line.starts_with("Exec=")).unwrap();
    assert_eq!(
        exec,
        format!(
            r#"Exec="{}/Games/Crescent \\$iege \\"100%%\\"/cs-launcher" %u"#,
            root.display()
        )
    );
    validate_desktop_entry(&desktop.entry_path());
    assert_eq!(stamp(&desktop.mime_path()), package);
    assert_eq!(tool_runs(&desktop_tool).len(), 2);
    assert_eq!(tool_runs(&mime_tool).len(), 1);
}

#[test]
fn lch_010_portable_mode_registers_nothing() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let exe = root.join("install/cs-launcher");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(root.join("install/portable.toml"), "").unwrap();
    let files = LauncherFiles::new(
        Paths::resolve(&exe, Platform::Linux, || Err(io::Error::other("portable"))).unwrap(),
    );
    let (desktop_tool, mime_tool) = tools(root, 0);
    let desktop = DesktopRegistration::new(root.join("data"), &desktop_tool, &mime_tool);
    assert!(matches!(
        start_once(&files, &exe, &desktop).registration,
        Registered::Skipped
    ));
    assert!(!root.join("data").exists());
    assert!(tool_runs(&desktop_tool).is_empty() && tool_runs(&mime_tool).is_empty());
}

#[test]
fn lch_010_failing_or_missing_update_tools_are_ignored() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let files = standard_files(root);
    let exe = root.join("install/cs-launcher");

    let (desktop_tool, mime_tool) = tools(root, 3);
    let failing = DesktopRegistration::new(root.join("data"), &desktop_tool, &mime_tool);
    assert!(!failing.refresh_desktop_database().unwrap().success());
    assert!(!failing.refresh_mime_database().unwrap().success());
    assert_eq!(rewritten(start_once(&files, &exe, &failing)), (true, true));
    assert_eq!(tool_runs(&desktop_tool).len(), 2);
    assert_eq!(tool_runs(&mime_tool).len(), 2);
    assert_eq!(
        fs::read_to_string(failing.entry_path()).unwrap(),
        desktop_entry(&exe).unwrap()
    );
    assert_eq!(fs::read_to_string(failing.mime_path()).unwrap(), MIME_PACKAGE);

    let missing = DesktopRegistration::new(root.join("other"), root.join("absent-1"), root.join("absent-2"));
    assert_eq!(
        missing.refresh_desktop_database().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        missing.refresh_mime_database().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(matches!(
        start_once(&files, &exe, &missing).registration,
        Registered::Done(Registration {
            entry: Refresh::Written(None),
            mime: Refresh::Written(None),
        })
    ));
    assert_eq!(
        fs::read_to_string(missing.entry_path()).unwrap(),
        desktop_entry(&exe).unwrap()
    );
    assert_eq!(fs::read_to_string(missing.mime_path()).unwrap(), MIME_PACKAGE);
}

#[test]
fn lch_010_binary_registers_under_xdg_data_home_and_opens_file_urls() {
    if !binary_has_no_build_host() {
        return;
    }
    let fixture = Fixture::new();
    let root = fixture.folder.path();
    let home = root.join("home");
    let data = root.join("data");
    let cwd = root.join("cwd");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    let realm = fixture.realm_file(Some(&fixture.build_key.public_key()));
    let exe = fs::canonicalize(env!("CARGO_BIN_EXE_cs-launcher")).unwrap();
    let variables = [
        ("XDG_DATA_HOME", data.clone()),
        ("XDG_CONFIG_HOME", root.join("config")),
        ("XDG_CACHE_HOME", root.join("cache")),
        ("XDG_STATE_HOME", root.join("state")),
        ("PATH", root.join("bin")),
    ];
    let env: Vec<_> = variables
        .iter()
        .map(|(name, value)| (*name, value.as_path()))
        .collect();
    // A PATH whose update tools fail: the start still succeeds.
    let (desktop_tool, mime_tool) = tools(root, 1);
    let output = run_binary(&exe, &home, &cwd, &[&file_url(&realm)], &env);
    let entry = data.join("applications").join(DESKTOP_FILE);
    let package = data.join("mime/packages").join(MIME_FILE);
    assert_eq!(fs::read_to_string(&entry).unwrap(), desktop_entry(&exe).unwrap());
    assert_eq!(fs::read_to_string(&package).unwrap(), MIME_PACKAGE);
    // The tools may still be running after the short headless start has exited.
    wait_for("both update tools", || {
        tool_runs(&desktop_tool).len() == 1 && tool_runs(&mime_tool).len() == 1
    });
    assert_eq!(
        tool_runs(&desktop_tool),
        [data.join("applications").display().to_string()]
    );
    assert_eq!(tool_runs(&mime_tool), [data.join("mime").display().to_string()]);
    assert!(!home.join(".local").exists());
    // The `file:` URL that `%u` may pass reached the realm confirmation.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Confirm this realm") && stdout.contains("Synthetic Realm"),
        "{output:?}"
    );

    // Without either update tool on PATH, the start still registers and succeeds.
    fs::remove_dir_all(root.join("bin")).unwrap();
    fs::remove_file(&entry).unwrap();
    fs::remove_file(&package).unwrap();
    run_binary(&exe, &home, &cwd, &[], &env);
    assert_eq!(fs::read_to_string(&entry).unwrap(), desktop_entry(&exe).unwrap());
    assert_eq!(fs::read_to_string(&package).unwrap(), MIME_PACKAGE);
}

#[test]
fn lch_010_started_with_a_path_a_file_url_or_a_link() {
    assert_eq!(
        OpenRequest::from_argument(Some("file:///tmp/My%20Realm.csrealm".as_ref())).unwrap(),
        OpenRequest::File("/tmp/My Realm.csrealm".into())
    );
    assert_eq!(
        OpenRequest::from_argument(Some("FILE://localhost/tmp/realm.csrealm".as_ref())).unwrap(),
        OpenRequest::File("/tmp/realm.csrealm".into())
    );
    assert!(OpenRequest::from_argument(Some("file://remote.example/realm.csrealm".as_ref())).is_err());
    assert_eq!(
        OpenRequest::from_argument(Some("/tmp/realm.csrealm".as_ref())).unwrap(),
        OpenRequest::File("/tmp/realm.csrealm".into())
    );
    assert_eq!(
        OpenRequest::from_argument(Some("csrealm://realm.example.test/live".as_ref())).unwrap(),
        OpenRequest::Link("csrealm://realm.example.test/live".into())
    );
    // A menu start passes no argument for `%u`.
    assert_eq!(OpenRequest::from_argument(None).unwrap(), OpenRequest::Focus);
}
