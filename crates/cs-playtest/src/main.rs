//! TST-046: the local playtest tool for Windows and Linux.
//!
//! It builds the server, client and launcher from this checkout, packs and signs an assets
//! checkout into a release (or takes a composed release store), makes a self-signed loopback
//! certificate, starts a fresh loopback realm with `accounts.auto_register` and two printed test
//! accounts, starts the client against it and keeps the realm running until Ctrl-C (Ctrl-Break on
//! Windows) or `--stop` from another terminal. It needs only the Rust toolchain, and Git LFS for
//! the assets checkout. Its state and logs go in the PLAT-030 folders (see `folders`).
//!
//! From a release download (Q-1711), the server, packer, client and launcher beside this tool are
//! used as they are, and nothing is built (see `programs` for the rule).

mod args;
mod build;
mod config;
mod fingerprint;
mod folders;
mod http;
mod programs;
mod server;
mod signals;
mod stage;
mod tls;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use args::{Mode, Options, USAGE};
use config::{Content, RealmFile};
use folders::{Folders, link_dir, link_file, private_dir, remove_any, write_atomic};
use programs::Programs;
use server::{Realm, STOP_TIMEOUT, Server, StopMethod};

/// A failure, reported as `playtest: <message>`.
#[derive(Debug)]
pub struct Error(String);

impl Error {
    pub fn msg(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    pub fn io(path: &Path, error: io::Error) -> Self {
        Self(format!("{}: {error}", path.display()))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// `bytes` random bytes as lowercase hex.
pub fn random_hex(bytes: usize) -> Result<String, Error> {
    use ring::rand::SecureRandom as _;
    let mut buffer = vec![0; bytes];
    ring::rand::SystemRandom::new()
        .fill(&mut buffer)
        .map_err(|_| Error::msg("no system random source"))?;
    Ok(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}

const REALM: &str = "playtest";

fn main() -> ExitCode {
    let options = match args::parse(std::env::args_os().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("playtest: {error}");
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("playtest: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(options: Options) -> Result<(), Error> {
    match &options.mode {
        Mode::Help => {
            print!("{USAGE}");
            Ok(())
        }
        Mode::PrintStoreCopy(release) => print_copy(release),
        Mode::Stop => stop(&discover()?),
        Mode::Crescent { .. } | Mode::PackageStore(_) => playtest(&options),
    }
}

fn discover() -> Result<Folders, Error> {
    Folders::discover().map_err(|error| Error::msg(format!("cannot find the user folders: {error}")))
}

/// The record of the running realm in the state folder.
fn write_current(folders: &Folders, run: &Path, method: StopMethod) -> Result<(), Error> {
    let mut table = toml::Table::new();
    table.insert("run".into(), run.to_string_lossy().into_owned().into());
    table.insert("stop".into(), method.name().into());
    write_atomic(&folders.current(), table.to_string().as_bytes())
}

fn read_current(folders: &Folders) -> Option<(PathBuf, StopMethod)> {
    let table: toml::Table = fs::read_to_string(folders.current()).ok()?.parse().ok()?;
    let run = PathBuf::from(table.get("run")?.as_str()?);
    let method = StopMethod::from_name(table.get("stop")?.as_str()?)?;
    Some((run, method))
}

fn stop(folders: &Folders) -> Result<(), Error> {
    let stopped = match read_current(folders) {
        Some((run, method)) => server::stop_remote(&run, method)?,
        None => false,
    };
    println!(
        "{}",
        if stopped {
            "Playtest realm stopped."
        } else {
            "No running playtest realm."
        }
    );
    Ok(())
}

/// Root commands that copy a release store somewhere this user can read (Linux).
fn print_copy(release: &Path) -> Result<(), Error> {
    if !cfg!(unix) {
        return Err(Error::msg("--print-store-copy is for Linux hosts"));
    }
    let release = std::path::absolute(release).map_err(|error| Error::io(release, error))?;
    let (release, store) = if release.file_name() == Some(OsStr::new("store")) {
        (release.parent().unwrap_or(&release).to_owned(), release.clone())
    } else {
        (release.clone(), release.join("store"))
    };
    let name = release.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let valid = name
        .bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if !valid {
        return Err(Error::msg("invalid release directory name"));
    }
    let destination = Path::new("/srv/cs/releases").join(name);
    let target = destination.join("store");
    println!("sudo install -d -m 755 /srv/cs/releases");
    println!("sudo chmod o+x /srv/cs  # traverse only; other folders keep their permissions");
    println!("sudo install -d -m 755 {}", quote(destination.as_os_str()));
    println!(
        "sudo cp -aT -- {} {}",
        quote(store.as_os_str()),
        quote(target.as_os_str())
    );
    println!("sudo chmod -R a+rX {}", quote(target.as_os_str()));
    let runner = match std::env::current_exe() {
        Ok(tool) if Programs::for_this_tool().is_prebuilt() => command_line(&tool, &[]),
        _ => "tools/playtest.sh".to_owned(),
    };
    println!(
        "# Then run: {runner} --package-store {}",
        quote(target.as_os_str())
    );
    Ok(())
}

/// One word for the user's shell: POSIX shells on Unix, PowerShell on Windows.
fn quote(word: &OsStr) -> String {
    let text = word.to_string_lossy();
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_./:=@%+,-".contains(&byte));
    if plain {
        return text.into_owned();
    }
    if cfg!(windows) {
        format!("'{}'", text.replace('\'', "''"))
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

/// A command line the user can paste. PowerShell needs `&` before a quoted program.
fn command_line(program: &Path, args: &[&OsStr]) -> String {
    let mut words = vec![quote(program.as_os_str())];
    if cfg!(windows) {
        words.insert(0, "&".into());
    }
    words.extend(args.iter().map(|arg| quote(arg)));
    words.join(" ")
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The launcher's build-package platform and client path (cs-launcher's `platform`).
fn client_platform() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some(("windows-x86-64", "bin/cs-client.exe")),
        ("linux", "x86_64") => Some(("linux-x86-64", "bin/cs-client")),
        _ => None,
    }
}

/// The release build whose client and launcher go into the launcher's build package.
const LAUNCHER_BUILD: &[&str] = &["-p", "cs-client", "-p", "cs-launcher", "-p", "cs-pack"];
/// The developer client for the direct client command, with the packer when the run packs assets.
const DEV_BUILD: &[&str] = &[
    "-p",
    "cs-client",
    "-p",
    "cs-launcher",
    "--features",
    "cs-client/dev",
];
const DEV_BUILD_WITH_PACK: &[&str] = &[
    "-p",
    "cs-client",
    "-p",
    "cs-launcher",
    "--features",
    "cs-client/dev",
    "-p",
    "cs-pack",
];
const SERVER_BUILD: &[&str] = &["-p", "cs-server"];

/// A checkout run's Cargo builds, in order. Prebuilt programs answer each with their own folder.
fn build_plan(launcher: bool, crescent: bool) -> Vec<&'static [&'static str]> {
    let mut plan = Vec::new();
    if launcher {
        plan.push(LAUNCHER_BUILD);
    }
    plan.push(if crescent { DEV_BUILD_WITH_PACK } else { DEV_BUILD });
    plan.push(SERVER_BUILD);
    plan
}

fn engine_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    root.canonicalize().unwrap_or(root)
}

/// What the run leaves to clean up, whichever way it ends.
struct Session {
    run: PathBuf,
    current: PathBuf,
    cache_tmp: Option<PathBuf>,
    realm: Option<Realm>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(realm) = &mut self.realm
            && matches!(realm.exited(), Ok(None))
        {
            #[cfg(windows)]
            let clean = realm.method == StopMethod::StopFile;
            #[cfg(not(windows))]
            let clean = true;
            let stopped =
                clean && realm.request_stop().is_ok() && matches!(realm.wait_exit(STOP_TIMEOUT), Ok(Some(_)));
            if !stopped {
                let _ = realm.child.kill();
                let _ = realm.child.wait();
            }
        }
        if let Some(tmp) = &self.cache_tmp {
            let _ = fs::remove_dir_all(tmp);
        }
        let ours = fs::read_to_string(&self.current)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|table| table.get("run").and_then(|run| run.as_str().map(PathBuf::from)))
            .is_some_and(|run| run == self.run);
        if ours {
            let _ = fs::remove_file(&self.current);
        }
    }
}

fn interrupted(signals: &Receiver<()>) -> Result<(), Error> {
    match signals.try_recv() {
        Ok(()) => Err(Error::msg("interrupted")),
        Err(_) => Ok(()),
    }
}

struct Step {
    name: &'static str,
    started: Instant,
}

impl Step {
    /// A step that only a checkout run takes (a build).
    fn start_unless(skip: bool, name: &'static str) -> Option<Self> {
        (!skip).then(|| Self::start(name))
    }

    fn finish_some(step: Option<Self>) {
        if let Some(step) = step {
            step.finish();
        }
    }

    fn start(name: &'static str) -> Self {
        eprintln!("playtest: {name}...");
        Self {
            name,
            started: Instant::now(),
        }
    }

    fn finish(self) {
        eprintln!(
            "playtest: {} completed in {}s",
            self.name,
            self.started.elapsed().as_secs()
        );
    }
}

/// How a helper program's output is handled.
enum Output<'a> {
    Inherit,
    Log(&'a Path),
    Capture,
}

/// Run a helper program in `cwd`. Returns its standard output when captured.
fn tool(program: &Path, args: &[&OsStr], cwd: &Path, output: Output<'_>) -> Result<String, Error> {
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd).stdin(Stdio::null());
    let describe = || {
        let name = program.file_name().unwrap_or_default().to_string_lossy();
        let first = args.first().map(|arg| arg.to_string_lossy()).unwrap_or_default();
        format!("{name} {first}")
    };
    match output {
        Output::Inherit => {}
        Output::Log(path) => {
            let log = fs::File::create(path).map_err(|error| Error::io(path, error))?;
            let err = log.try_clone().map_err(|error| Error::io(path, error))?;
            command.stdout(log).stderr(err);
        }
        Output::Capture => {
            command.stdout(Stdio::piped());
        }
    }
    let result = command
        .output()
        .map_err(|error| Error::msg(format!("could not run {}: {error}", describe())))?;
    if !result.status.success() {
        return Err(Error::msg(format!("{} failed ({})", describe(), result.status)));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

fn os<S: AsRef<OsStr> + ?Sized>(value: &S) -> &OsStr {
    value.as_ref()
}

/// `cs-pack keygen`: write a signing key and return its realm-file inline table.
fn keygen(pack: &Path, run: &Path, file: &str) -> Result<String, Error> {
    let output = tool(pack, &[os("keygen"), os("--out"), os(file)], run, Output::Capture)?;
    output
        .lines()
        .last()
        .map(str::to_owned)
        .ok_or_else(|| Error::msg("cs-pack keygen printed no key"))
}

/// The UTC time as cs-pack's `--created` wants it.
fn created() -> Result<String, Error> {
    let format = time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");
    time::OffsetDateTime::now_utc()
        .format(format)
        .map_err(|error| Error::msg(error.to_string()))
}

struct Compose<'a> {
    pack: &'a Path,
    run: &'a Path,
    store: &'a Path,
    package: &'a str,
    created: &'a str,
}

impl Compose<'_> {
    /// Point the store at a packed cache entry, then compose, sign and verify this run's release.
    fn compose<'p>(&self, entry: &Path, output: impl Fn() -> Output<'p>) -> Result<(), Error> {
        self.attach(entry)?;
        let store = self.store.as_os_str();
        tool(
            self.pack,
            &[
                os("release"),
                os("--out"),
                store,
                os("--realm"),
                os(REALM),
                os("--channel"),
                os("live"),
                os("--number"),
                os("1"),
                os("--created"),
                os(self.created),
                os("--package"),
                os(self.package),
            ],
            self.run,
            output(),
        )?;
        let release = self.store.join("channels/live.release");
        tool(
            self.pack,
            &[
                os("sign"),
                release.as_os_str(),
                os("--key"),
                os("content-signing.pem"),
            ],
            self.run,
            output(),
        )?;
        let realm_file = format!("{REALM}.csrealm");
        tool(
            self.pack,
            &[os("verify"), store, os("--realm-file"), os(&realm_file)],
            self.run,
            output(),
        )?;
        Ok(())
    }

    fn attach(&self, entry: &Path) -> Result<(), Error> {
        link_dir(&entry.join("blobs"), &self.store.join("blobs"))?;
        link_dir(&entry.join("packages"), &self.store.join("packages"))
    }
}

/// Keep the three most recently used packs and remove abandoned temporary ones.
fn prune_packs(cache: &Path, current: &str) -> Result<(), Error> {
    let is_key =
        |name: &str| name.len() == 64 && name.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    let mut entries = Vec::new();
    for entry in fs::read_dir(cache).map_err(|error| Error::io(cache, error))? {
        let entry = entry.map_err(|error| Error::io(cache, error))?;
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_key(&name) {
            let used = fs::metadata(path.join("last-used"))
                .and_then(|metadata| metadata.modified())
                .ok();
            entries.push((name == current, used, path));
        } else if let Some((key, pid)) = name.split_once(".tmp.")
            && is_key(key)
            && !pid.is_empty()
            && pid.bytes().all(|byte| byte.is_ascii_digit())
        {
            remove_any(&path)?;
        }
    }
    entries.sort_by_key(|entry| std::cmp::Reverse((entry.0, entry.1)));
    for (_, _, path) in entries.iter().skip(3) {
        remove_any(path)?;
    }
    Ok(())
}

/// Sign a release for a release-build client with a new key of this run (written to `signature`). Returns the
/// key's realm-file inline table, as `cs-pack keygen` prints it.
fn sign_for_client(release: &[u8], signature: &Path) -> Result<String, Error> {
    use base64::Engine as _;
    let key =
        cs_pack_core::SecretKey::generate().map_err(|error| Error::msg(format!("signing key: {error}")))?;
    let signed = cs_pack_core::sign_release(release, &[&key])
        .map_err(|error| Error::msg(format!("signing the client's release: {error}")))?;
    fs::write(signature, signed).map_err(|error| Error::io(signature, error))?;
    let public = key.public_key();
    Ok(format!(
        "{{ id = \"{}\", key = \"{}\" }}",
        public.id(),
        base64::engine::general_purpose::STANDARD.encode(public.as_bytes())
    ))
}

/// A launch token for a release-build client (LCH-030), as the launcher gives one: 32 random bytes as hex,
/// stored in the realm's client cache folder, where the client takes it for 60 s.
fn launch_token(cache: &Path) -> Result<String, Error> {
    let token = random_hex(32)?;
    write_atomic(&cache.join("launch-token"), token.as_bytes())?;
    Ok(token)
}

/// Copy the client into the launcher's build package, without debug information where `strip`
/// is available (it is not needed: Windows keeps debug information in a separate file).
fn copy_client(source: &Path, destination: &Path) -> Result<(), Error> {
    if cfg!(target_os = "linux") {
        let stripped = Command::new("strip")
            .arg("--strip-debug")
            .arg("-o")
            .arg(destination)
            .arg(source)
            .status()
            .is_ok_and(|status| status.success());
        if stripped {
            return Ok(());
        }
    }
    fs::copy(source, destination)
        .map(drop)
        .map_err(|error| Error::io(destination, error))
}

fn playtest(options: &Options) -> Result<(), Error> {
    let (input, crescent, repack) = match &options.mode {
        Mode::Crescent { assets, repack } => (assets, true, *repack),
        Mode::PackageStore(store) => (store, false, false),
        _ => return Err(Error::msg("internal error: not a playtest mode")),
    };
    let input = std::path::absolute(input).map_err(|error| Error::io(input, error))?;
    let programs = Programs::for_this_tool();
    let engine = programs.fingerprint_input();
    // A checkout's direct client is a developer build started with `--dev`. A prebuilt client is the
    // release build, which checks its release and wants a launch token as the launcher gives it.
    let developer = !programs.is_prebuilt();
    let folders = discover()?;
    let signals = signals::install();

    let mut supplied_store = None;
    if crescent {
        let descriptor = input.join("package/package.toml");
        if fs::File::open(&descriptor).is_err() {
            return Err(Error::msg(
                "expected a readable assets checkout with package/package.toml",
            ));
        }
    } else {
        let readable = |store: &Path| fs::File::open(store.join("channels/live.release")).is_ok();
        let store = if readable(&input) {
            input.clone()
        } else {
            input.join("store")
        };
        if !readable(&store) {
            return Err(Error::msg(if cfg!(unix) {
                "cannot read channels/live.release; use --print-store-copy to prepare access"
            } else {
                "cannot read channels/live.release in that folder or its store folder"
            }));
        }
        supplied_store = Some(store);
    }
    let launcher = crescent && client_platform().is_some();

    private_dir(&folders.state).map_err(|error| Error::io(&folders.state, error))?;
    let _lock = folders::lock(&folders.state)?;
    let run = folders::new_run(&folders.state)?;
    let mut session = Session {
        run: run.clone(),
        current: folders.current(),
        cache_tmp: None,
        realm: None,
    };
    match &programs {
        Programs::Prebuilt(folder) => println!(
            "Using the programs in {}. Run directory {}",
            folder.display(),
            run.display()
        ),
        Programs::Checkout(_) => println!("Building release binaries. Run directory {}", run.display()),
    }

    let fingerprint = if crescent {
        Some(fingerprint::fingerprint(&input, &engine)?)
    } else {
        None
    };

    let mut cargo = build::release;
    // The plan's builds in order, one per call. Prebuilt programs answer each with their folder.
    let mut builds = build_plan(launcher, crescent)
        .into_iter()
        .map(|args| programs.bin(args, &mut cargo));
    let mut next_bin = || {
        builds
            .next()
            .unwrap_or_else(|| Err(Error::msg("internal error: no build left")))
    };
    let step = Step::start_unless(programs.is_prebuilt(), "building client");
    if launcher {
        let bin = next_bin()?;
        let package_bin = run.join("build-package/bin");
        let launcher_dir = run.join("launcher");
        for folder in [&package_bin, &launcher_dir] {
            private_dir(folder).map_err(|error| Error::io(folder, error))?;
        }
        let portable = launcher_dir.join("portable.toml");
        fs::write(&portable, "").map_err(|error| Error::io(&portable, error))?;
        let launcher_exe = launcher_dir.join(exe("cs-launcher"));
        fs::copy(bin.join(exe("cs-launcher")), &launcher_exe)
            .map_err(|error| Error::io(&launcher_exe, error))?;
        copy_client(&bin.join(exe("cs-client")), &package_bin.join(exe("cs-client")))?;
        // The client also reports its profile API. The launcher accepts only the two PKG-062
        // fields in a build package's formats.json.
        let formats = tool(
            &bin.join(exe("cs-client")),
            &[os("--formats")],
            &run,
            Output::Capture,
        )?;
        let formats: serde_json::Value = serde_json::from_str(&formats)
            .map_err(|error| Error::msg(format!("cs-client --formats: {error}")))?;
        let kept = serde_json::json!({ "format": formats.get("format"), "kinds": formats.get("kinds") });
        let path = run.join("build-package/formats.json");
        fs::write(&path, kept.to_string()).map_err(|error| Error::io(&path, error))?;
    }
    let bin = next_bin()?;
    Step::finish_some(step);
    interrupted(&signals)?;
    let step = Step::start_unless(programs.is_prebuilt(), "building server");
    let server_bin = next_bin()?;
    Step::finish_some(step);
    interrupted(&signals)?;

    let identity = tls::loopback().map_err(|error| Error::msg(format!("certificate: {error}")))?;
    for (name, text) in [
        ("server.crt", &identity.cert_pem),
        ("server.key", &identity.key_pem),
    ] {
        let path = run.join(name);
        fs::write(&path, text).map_err(|error| Error::io(&path, error))?;
    }

    let step = Step::start("packing");
    let pack = bin.join(exe("cs-pack"));
    let created = created()?;
    let mut content_key = None;
    let realm_name;
    let number: NonZeroU64;
    let store;
    if let Some(fingerprint) = &fingerprint {
        store = run.join("store");
        realm_name = REALM.to_owned();
        number = NonZeroU64::MIN;
        let key = keygen(&pack, &run, "content-signing.pem")?;
        let provisional = RealmFile {
            id: REALM,
            content_url: "http://127.0.0.1",
            content_key: Some(&key),
            pin: &identity.pin,
            builds: None,
        };
        let realm_path = run.join(format!("{REALM}.csrealm"));
        fs::write(&realm_path, provisional.text(1)).map_err(|error| Error::io(&realm_path, error))?;
        content_key = Some(key);

        let cache = &folders.cache;
        let entry = cache.join(&fingerprint.key);
        for folder in [cache, &store] {
            private_dir(folder).map_err(|error| Error::io(folder, error))?;
        }
        let compose = Compose {
            pack: &pack,
            run: &run,
            store: &store,
            package: &fingerprint.package,
            created: &created,
        };
        let verify_log = run.join("cache-verify.log");
        let entry_is_dir = fs::symlink_metadata(&entry).is_ok_and(|metadata| metadata.is_dir());
        if !repack && entry_is_dir && compose.compose(&entry, || Output::Log(&verify_log)).is_ok() {
            if fingerprint::fingerprint(&input, &engine)? != *fingerprint {
                return Err(Error::msg("pack inputs changed during startup; run again"));
            }
            println!("Reused assets pack {}.", fingerprint.key);
        } else {
            if repack {
                println!("Repacking assets pack {} (--repack).", fingerprint.key);
            } else if fs::symlink_metadata(&entry).is_ok() {
                println!(
                    "Cached assets pack {} failed verification. Rebuilding (see {}).",
                    fingerprint.key,
                    verify_log.display()
                );
                remove_any(&entry)?;
            } else {
                println!("Building assets pack {} (cache miss).", fingerprint.key);
            }
            let tmp = cache.join(format!("{}.tmp.{}", fingerprint.key, std::process::id()));
            remove_any(&tmp)?;
            fs::create_dir(&tmp).map_err(|error| Error::io(&tmp, error))?;
            session.cache_tmp = Some(tmp.clone());
            let staged = run.join("package");
            let package_dir = if stage::prepare(&input, &staged)? {
                staged
            } else {
                input.join("package")
            };
            tool(
                &pack,
                &[
                    os("build"),
                    package_dir.as_os_str(),
                    os("--out"),
                    tmp.as_os_str(),
                    os("--set"),
                    os("pack.compression_level=3"),
                ],
                &run,
                Output::Inherit,
            )?;
            compose.compose(&tmp, || Output::Inherit)?;
            if fingerprint::fingerprint(&input, &engine)? != *fingerprint {
                return Err(Error::msg("pack inputs changed during the build; run again"));
            }
            remove_any(&entry)?;
            fs::rename(&tmp, &entry).map_err(|error| Error::io(&entry, error))?;
            session.cache_tmp = None;
            compose.attach(&entry)?;
            println!("Rebuilt assets pack {}.", fingerprint.key);
        }
        let used = entry.join("last-used");
        fs::write(&used, &created).map_err(|error| Error::io(&used, error))?;
        prune_packs(cache, &fingerprint.key)?;
    } else {
        // A composed release already has a realm and release number. Keep both and mount the
        // store in place. The server validates the manifest at start.
        let supplied = supplied_store.unwrap_or_default();
        let path = supplied.join("channels/live.release");
        let bytes = fs::read(&path).map_err(|error| Error::io(&path, error))?;
        let manifest = cs_pack_core::ReleaseManifest::decode_zstd(&bytes, &cs_pack_core::Limits::default())
            .map_err(|error| Error::msg(format!("{}: {error}", path.display())))?;
        let release = manifest.identity();
        if release.channel.as_str() != "live" {
            return Err(Error::msg("invalid live release identity"));
        }
        realm_name = release.realm.as_str().to_owned();
        number = release.release;
        store = supplied;
        println!("Using the composed release in place.");
    }

    let mut build_key = None;
    if launcher {
        let (platform, _) = client_platform().unwrap_or_default();
        let version = env!("CARGO_PKG_VERSION");
        let package = format!("client.{platform}@{version}");
        let descriptor = format!(
            "name = \"client.{platform}\"\nversion = \"{version}\"\n[kinds]\nraw = [\"**\"]\n[roles]\nclient = [\"**\"]\n"
        );
        let path = run.join("build-package/package.toml");
        fs::write(&path, descriptor).map_err(|error| Error::io(&path, error))?;
        let builds = run.join("http/builds");
        tool(
            &pack,
            &[
                os("build"),
                os("build-package"),
                os("--out"),
                builds.as_os_str(),
                os("--set"),
                os("pack.compression_level=3"),
            ],
            &run,
            Output::Inherit,
        )?;
        tool(
            &pack,
            &[
                os("release"),
                os("--out"),
                builds.as_os_str(),
                os("--realm"),
                os("builds"),
                os("--channel"),
                os("live"),
                os("--number"),
                os("1"),
                os("--created"),
                os(&created),
                os("--client-minimum"),
                os(version),
                os("--client-recommended"),
                os(version),
                os("--package"),
                os(&package),
            ],
            &run,
            Output::Inherit,
        )?;
        build_key = Some(keygen(&pack, &run, "build-signing.pem")?);
        let release = builds.join("channels/live.release");
        tool(
            &pack,
            &[
                os("sign"),
                release.as_os_str(),
                os("--key"),
                os("build-signing.pem"),
            ],
            &run,
            Output::Inherit,
        )?;
    }
    step.finish();
    interrupted(&signals)?;

    let mut content_url = "http://127.0.0.1".to_owned();
    let mut build_url = None;
    if launcher {
        // Only client-visible files are published: never the TLS keys, the database or
        // server-only content.
        let site = http::Site::new(run.join("http"), store.clone())?;
        let port = http::serve(site, &run.join("http.log"))?;
        content_url = format!("http://127.0.0.1:{port}/content");
        build_url = Some(format!("http://127.0.0.1:{port}/builds"));
    }
    let realm_file = RealmFile {
        id: &realm_name,
        content_url: &content_url,
        content_key: content_key.as_deref(),
        pin: &identity.pin,
        builds: build_url.as_deref().zip(build_key.as_deref()),
    };
    // Login and world share one OS-assigned port (NET-003). The server's realm file supplies
    // only identity and signing trust.
    let realm_path = format!("{realm_name}.csrealm");
    let content = if crescent {
        let path = run.join(&realm_path);
        fs::write(&path, realm_file.text(1)).map_err(|error| Error::io(&path, error))?;
        Content::Composed {
            store: &store,
            realm_file: &realm_path,
        }
    } else {
        Content::Store {
            store: &store,
            realm: &realm_name,
        }
    };
    let path = run.join("server.toml");
    fs::write(&path, config::server_toml(&content)).map_err(|error| Error::io(&path, error))?;

    let step = Step::start("starting the server");
    let server = Server {
        binary: server_bin.join(exe("cs-server")),
        run: run.clone(),
    };
    server.admin(&["migrate"], None)?;
    let player_password = random_hex(12)?;
    let gm_password = random_hex(12)?;
    server.admin(&["account", "create", "Playtester"], Some(&player_password))?;
    server.admin(&["account", "create", "PlaytestGM"], Some(&gm_password))?;
    server.admin(&["account", "set-gm", "PlaytestGM", "2"], None)?;
    let method = StopMethod::choose(&server.run_help());
    #[cfg(windows)]
    if method == StopMethod::Console {
        eprintln!(
            "playtest: this cs-server has no --stop-file option. Stop the realm with Ctrl-C (Ctrl-Break \
             ends it without saving); --stop from another terminal needs that option."
        );
    }
    let realm = session.realm.insert(server.start(method)?);
    let port = realm.wait_ready(Duration::from_secs(180))?;
    step.finish();

    let client_dir = run.join("client");
    let settings = client_dir.join("settings").join(&realm_name);
    let cache = client_dir.join("cache").join(&realm_name);
    for folder in [&settings, &cache.join("releases")] {
        private_dir(folder).map_err(|error| Error::io(folder, error))?;
    }
    let portable = client_dir.join("portable.toml");
    fs::write(&portable, "").map_err(|error| Error::io(&portable, error))?;
    link_dir(&store.join("blobs"), &cache.join("blobs"))?;
    let release = cache.join(format!("releases/live-{number}.release"));
    link_file(&store.join("channels/live.release"), &release)?;
    let client_key;
    let mut client_realm_file = realm_file;
    if !developer && !crescent {
        // A release client checks the release's signature against its realm file, and a store supplied as-is
        // was signed with a key this run does not know: sign the client's copy with a key of the run.
        let bytes = fs::read(&release).map_err(|error| Error::io(&release, error))?;
        client_key = sign_for_client(&bytes, &release.with_extension("release.sig"))?;
        client_realm_file.content_key = Some(&client_key);
    } else {
        let signature = store.join("channels/live.release.sig");
        if signature.is_file() {
            link_file(&signature, &release.with_extension("release.sig"))?;
        }
    }
    let client_realm = settings.join("realm.csrealm");
    fs::write(&client_realm, client_realm_file.text(port))
        .map_err(|error| Error::io(&client_realm, error))?;
    let marker = cache.join("current");
    fs::write(&marker, format!("live {number}\n")).map_err(|error| Error::io(&marker, error))?;
    write_current(&folders, &run, method)?;

    println!(
        "\nRealm {realm_name} at 127.0.0.1:{port} (login and world), PID {}",
        realm.child.id()
    );
    println!("Server log {}", realm.log.display());
    println!("Playtester password {player_password}\nPlaytestGM (GM level 2) password {gm_password}");
    println!("Or log in with any new account name and password: the playtest server creates it (ACC-005A).");
    println!("New accounts: names are 3 to 20 letters, digits or _; passwords are at least 8 characters.");
    let client = bin.join(exe("cs-client"));
    let token;
    let mut client_args: Vec<&OsStr> = vec![
        os("--realm"),
        os(&realm_name),
        os("--portable"),
        client_dir.as_os_str(),
    ];
    if developer {
        client_args.insert(0, os("--dev"));
    } else {
        token = launch_token(&cache)?;
        client_args.extend([os("--launch-token"), os(&token)]);
    }
    if options.trace_anim {
        client_args.extend([os("--set"), os("log.filter=cs_client::own_animation=debug")]);
    }
    let trace = if options.trace_anim {
        " (own-animation trace on)"
    } else {
        ""
    };
    println!(
        "\nDirect client command{trace}:\n  {}",
        command_line(&client, &client_args)
    );
    if !developer {
        println!("Its launch token is valid for 60 s. Run cs-playtest again for a new one.");
    }
    if launcher {
        let published = run.join("http/content").join(&realm_path);
        private_dir(&run.join("http/content")).map_err(|error| Error::io(&run, error))?;
        fs::copy(&client_realm, &published).map_err(|error| Error::io(&published, error))?;
        println!(
            "\nLauncher command (accept the local realm, then choose Play):\n  {}",
            command_line(
                &run.join("launcher").join(exe("cs-launcher")),
                &[published.as_os_str()]
            )
        );
    } else if crescent {
        println!("\nLauncher build packaging is available on x86-64. Use the direct client.");
    } else {
        println!("\nLauncher unavailable for a store supplied as-is. Use the direct client.");
    }
    let mut client_child: Option<Child> = None;
    if options.start_client {
        let log_path = run.join("client.log");
        let log = fs::File::create(&log_path).map_err(|error| Error::io(&log_path, error))?;
        let err = log.try_clone().map_err(|error| Error::io(&log_path, error))?;
        let mut command = Command::new(&client);
        command
            .args(&client_args)
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err);
        server::own_group(&mut command);
        match command.spawn() {
            Ok(child) => {
                println!("\nStarted the client (output in {}).", log_path.display());
                client_child = Some(child);
            }
            Err(error) => eprintln!("playtest: could not start the client: {error}"),
        }
    }
    let stop_hint: Vec<OsString> = vec!["--stop".into()];
    let stop_hint: Vec<&OsStr> = stop_hint.iter().map(OsString::as_os_str).collect();
    let tool_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(exe("cs-playtest")));
    println!(
        "\nStop with Ctrl-C{} or run this from another terminal:\n  {}",
        if cfg!(windows) { " or Ctrl-Break" } else { "" },
        command_line(&tool_exe, &stop_hint)
    );

    let mut stopping = false;
    let status = loop {
        if let Some(status) = realm.exited()? {
            break status;
        }
        if let Some(child) = &mut client_child
            && let Ok(Some(status)) = child.try_wait()
        {
            println!("The client exited ({status}).");
            client_child = None;
        }
        match signals.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => {
                if !stopping {
                    eprintln!("playtest: stopping the realm...");
                }
                stopping = true;
                realm.request_stop()?;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    session.realm = None;
    if status.success() {
        println!("Playtest realm stopped.");
        Ok(())
    } else {
        Err(Error::msg(format!(
            "the server exited with {status}; see {}",
            run.join("server.log").display()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_046_pack_cache_keeps_the_current_and_two_newest_entries() {
        let dir = tempfile::tempdir().unwrap();
        let key = |digit: char| digit.to_string().repeat(64);
        // Written oldest first; the current key is the oldest.
        for digit in ['1', '2', '3', '4', '5'] {
            let entry = dir.path().join(key(digit));
            fs::create_dir(&entry).unwrap();
            fs::write(entry.join("last-used"), "").unwrap();
            let file = fs::File::options()
                .write(true)
                .open(entry.join("last-used"))
                .unwrap();
            let age = Duration::from_secs(1000 - 100 * u64::from(digit.to_digit(10).unwrap()));
            file.set_modified(std::time::SystemTime::now() - age).unwrap();
        }
        fs::create_dir(dir.path().join(format!("{}.tmp.42", key('6')))).unwrap();
        fs::create_dir(dir.path().join("other")).unwrap();
        prune_packs(dir.path(), &key('1')).unwrap();
        let mut left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, vec![key('1'), key('4'), key('5'), "other".to_owned()]);
    }

    #[test]
    fn tst_046_prebuilt_client_trusts_its_release_and_gets_a_launch_token() {
        let dir = tempfile::tempdir().unwrap();
        let release = b"release bytes as the store holds them";
        let signature = dir.path().join("live-7.release.sig");
        let key = sign_for_client(release, &signature).unwrap();
        let realm = RealmFile {
            id: "store-realm",
            content_url: "http://127.0.0.1",
            content_key: Some(&key),
            pin: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=",
            builds: None,
        };
        // What a release client does with its installed realm file and release.
        let realm = cs_pack_core::Realm::parse(realm.text(4000).as_bytes(), true).unwrap();
        let signed = cs_pack_core::SignatureFile::parse(&fs::read(&signature).unwrap()).unwrap();
        signed.verify(release, realm.content_keys()).unwrap();
        assert!(signed.verify(b"other bytes", realm.content_keys()).is_err());
        // Each run signs with a key of its own.
        assert_ne!(sign_for_client(release, &signature).unwrap(), key);

        let token = launch_token(dir.path()).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("launch-token")).unwrap(),
            token
        );
        assert!(
            token.len() == 64
                && token
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_ne!(launch_token(dir.path()).unwrap(), token);
        assert!(launch_token(&dir.path().join("absent")).is_err());

        // The direct client of a checkout run is the developer build; a prebuilt run builds nothing.
        assert_eq!(
            build_plan(true, true),
            [LAUNCHER_BUILD, DEV_BUILD_WITH_PACK, SERVER_BUILD]
        );
        assert_eq!(build_plan(false, false), [DEV_BUILD, SERVER_BUILD]);
        assert!(DEV_BUILD.contains(&"cs-client/dev") && !LAUNCHER_BUILD.contains(&"--features"));
    }

    #[test]
    fn tst_046_printed_commands_quote_for_the_users_shell() {
        let line = command_line(
            Path::new("/opt/cs/cs-client"),
            &[os("--realm"), os("my realm"), os("it's")],
        );
        if cfg!(windows) {
            assert_eq!(line, "& /opt/cs/cs-client --realm 'my realm' 'it''s'");
        } else {
            assert_eq!(line, r"/opt/cs/cs-client --realm 'my realm' 'it'\''s'");
        }
    }

    #[test]
    fn tst_046_run_folders_are_private_and_one_playtest_holds_the_state_lock() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("logs/playtest");
        private_dir(&state).unwrap();
        let first = folders::new_run(&state).unwrap();
        let second = folders::new_run(&state).unwrap();
        assert_ne!(first, second);
        for run in [&first, &second] {
            let name = run.file_name().unwrap().to_str().unwrap();
            let hex = name.strip_prefix("run.").unwrap();
            assert!(
                hex.len() == 8 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{name}"
            );
            assert!(run.is_dir());
        }
        #[cfg(unix)]
        for folder in [&state, &first] {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", folder.display());
        }
        let missing = folders::new_run(&dir.path().join("absent")).unwrap_err();
        assert!(missing.to_string().contains("absent"), "{missing}");

        let lock = folders::lock(&state).unwrap();
        let busy = folders::lock(&state).unwrap_err();
        assert!(busy.to_string().contains("another playtest is running"), "{busy}");
        drop(lock);
        drop(folders::lock(&state).unwrap());

        let file = state.join("current.toml");
        write_atomic(&file, b"first").unwrap();
        write_atomic(&file, b"second").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "second");
        assert!(!state.join("current.tmp").exists());
        assert!(write_atomic(&dir.path().join("absent/current.toml"), b"x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn tst_046_links_replace_what_was_there_and_copies_keep_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = root.join("source");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested/a.txt"), "a").unwrap();
        fs::write(source.join("b.txt"), "b").unwrap();
        std::os::unix::fs::symlink("b.txt", source.join("link")).unwrap();

        let copy = root.join("copy");
        folders::copy_tree(&source, &copy).unwrap();
        assert_eq!(fs::read_to_string(copy.join("nested/a.txt")).unwrap(), "a");
        assert_eq!(fs::read_link(copy.join("link")).unwrap(), Path::new("b.txt"));
        assert!(folders::copy_tree(&root.join("absent"), &root.join("copy2")).is_err());

        // A folder link replaces a folder tree; a file link replaces a file.
        let shown = root.join("shown");
        fs::create_dir_all(shown.join("old")).unwrap();
        link_dir(&source, &shown).unwrap();
        assert_eq!(fs::read_link(&shown).unwrap(), source);
        assert_eq!(fs::read_to_string(shown.join("b.txt")).unwrap(), "b");
        let file = root.join("file");
        fs::write(&file, "old").unwrap();
        link_file(&source.join("b.txt"), &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "b");
        assert!(fs::symlink_metadata(&file).unwrap().is_symlink());

        // Removing a link leaves its target; a missing path is fine.
        remove_any(&shown).unwrap();
        assert!(fs::symlink_metadata(&shown).is_err());
        assert!(source.join("b.txt").exists());
        remove_any(&copy).unwrap();
        assert!(!copy.exists());
        remove_any(&root.join("absent")).unwrap();
    }

    #[test]
    fn tst_046_the_realm_record_is_read_back_and_removed_only_by_its_own_run() {
        let dir = tempfile::tempdir().unwrap();
        let folders = Folders {
            state: dir.path().join("state"),
            cache: dir.path().join("cache"),
        };
        assert!(read_current(&folders).is_none());
        // With no record, --stop finds nothing to stop.
        stop(&folders).unwrap();
        private_dir(&folders.state).unwrap();
        let run = folders.state.join("run.00ff00ff");
        fs::create_dir(&run).unwrap();
        write_current(&folders, &run, StopMethod::StopFile).unwrap();
        assert_eq!(read_current(&folders), Some((run.clone(), StopMethod::StopFile)));
        // The realm has no ready file (it is not running): nothing is stopped and no stop file is written.
        stop(&folders).unwrap();
        assert!(!run.join(server::STOP_FILE).exists());
        fs::write(folders.current(), "run = \"x\"\nstop = \"telepathy\"\n").unwrap();
        assert!(read_current(&folders).is_none());

        // Another run's record survives this run's cleanup; the cache's temporary folder does not.
        let other = folders.state.join("run.11111111");
        write_current(&folders, &other, StopMethod::StopFile).unwrap();
        let tmp = folders.cache.join("key.tmp.1");
        fs::create_dir_all(tmp.join("blobs")).unwrap();
        drop(Session {
            run: run.clone(),
            current: folders.current(),
            cache_tmp: Some(tmp.clone()),
            realm: None,
        });
        assert!(!tmp.exists());
        assert_eq!(read_current(&folders).map(|(run, _)| run), Some(other));
        write_current(&folders, &run, StopMethod::StopFile).unwrap();
        drop(Session {
            run,
            current: folders.current(),
            cache_tmp: None,
            realm: None,
        });
        assert!(!folders.current().exists());
    }

    #[test]
    fn tst_046_store_copy_commands_need_a_plain_release_name() {
        if !cfg!(unix) {
            assert!(print_copy(Path::new("release")).is_err());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for name in ["release-1.2_a", "9"] {
            print_copy(&dir.path().join(name)).unwrap();
            print_copy(&dir.path().join(name).join("store")).unwrap();
        }
        for name in ["-release", ".hidden", "two words", "quote'd", "_x"] {
            let error = print_copy(&dir.path().join(name)).unwrap_err();
            assert_eq!(error.to_string(), "invalid release directory name", "{name}");
        }
        assert!(print_copy(Path::new("/")).is_err());
    }

    #[test]
    fn tst_046_helper_programs_and_signals_report_their_failures() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-tool");
        let error = tool(
            &missing,
            &[os("keygen"), os("--out")],
            dir.path(),
            Output::Capture,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("could not run no-such-tool keygen:"),
            "{error}"
        );
        let log = dir.path().join("tool.log");
        assert!(tool(&missing, &[], dir.path(), Output::Log(&log)).is_err());
        assert!(log.exists(), "the log is opened before the program starts");
        let error = keygen(&missing, dir.path(), "content-signing.pem").unwrap_err();
        assert!(
            error.to_string().contains("could not run no-such-tool keygen"),
            "{error}"
        );
        assert!(
            tool(
                &missing,
                &[],
                &dir.path().join("absent"),
                Output::Log(&dir.path().join("absent/x.log"))
            )
            .is_err()
        );

        let (send, signals) = std::sync::mpsc::channel();
        interrupted(&signals).unwrap();
        send.send(()).unwrap();
        assert_eq!(interrupted(&signals).unwrap_err().to_string(), "interrupted");
        interrupted(&signals).unwrap();

        let hex = random_hex(6).unwrap();
        assert!(hex.len() == 12 && hex.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(random_hex(16).unwrap(), random_hex(16).unwrap());
        let stamp = created().unwrap();
        let bytes = stamp.as_bytes();
        assert_eq!(bytes.len(), 20, "{stamp}");
        assert_eq!((bytes[4], bytes[10], bytes[19]), (b'-', b'T', b'Z'), "{stamp}");
        assert!(exe("cs-server").starts_with("cs-server"));
        assert!(engine_root().join("crates/cs-playtest/Cargo.toml").is_file());
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(client_platform(), Some(("linux-x86-64", "bin/cs-client")));
        }
    }
}
