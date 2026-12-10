//! The realm's `cs-server`: administration commands, the running server and how it stops.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::Error;

/// The server writes this file in the run folder once it is ready, and removes it last when it
/// stops, after saving characters and closing the database.
pub const READY_FILE: &str = "cs-server.ready";
/// Creating this file in the run folder asks the server to stop.
pub const STOP_FILE: &str = "cs-server.stop";

/// How long a stop may take: the save timeout and storage drain, with room to spare.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(130);

/// How the tool asks the server to shut down cleanly (SRV-003).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopMethod {
    /// `cs-server run --stop-file <path>`: the server shuts down when the file appears and removes
    /// its ready file last. Works the same on every platform and from any terminal.
    StopFile,
    /// SIGTERM to the server process, for a server without `--stop-file`.
    #[cfg(unix)]
    Signal,
    /// A Windows server without `--stop-file`: it shares the console, so Ctrl-C there reaches it
    /// directly; nothing else can stop it cleanly.
    #[cfg(windows)]
    Console,
}

impl StopMethod {
    pub fn name(self) -> &'static str {
        match self {
            Self::StopFile => "stop-file",
            #[cfg(unix)]
            Self::Signal => "signal",
            #[cfg(windows)]
            Self::Console => "console",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "stop-file" => Some(Self::StopFile),
            #[cfg(unix)]
            "signal" => Some(Self::Signal),
            #[cfg(windows)]
            "console" => Some(Self::Console),
            _ => None,
        }
    }

    /// The stop file when the server lists `--stop-file` in its `run --help`, else the platform's
    /// fallback.
    pub fn choose(run_help: &str) -> Self {
        if run_help.contains("--stop-file") {
            return Self::StopFile;
        }
        #[cfg(unix)]
        return Self::Signal;
        #[cfg(windows)]
        return Self::Console;
    }
}

/// The server binary and the run folder its configuration lives in.
#[derive(Debug)]
pub struct Server {
    pub binary: PathBuf,
    pub run: PathBuf,
}

impl Server {
    /// A server command in the run folder. The server's `CS_*` settings could override the
    /// configuration file, so they are left out.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.binary);
        command.current_dir(&self.run);
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if upper.starts_with("CS_") {
                command.env_remove(&name);
            }
        }
        command
    }

    pub fn run_help(&self) -> String {
        self.command()
            .args(["run", "--help"])
            .stdin(Stdio::null())
            .output()
            .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
            .unwrap_or_default()
    }

    /// One administration command with `--config server.toml`, logged to `admin.log`.
    pub fn admin(&self, args: &[&str], stdin: Option<&str>) -> Result<(), Error> {
        let log_path = self.run.join("admin.log");
        let log = File::options()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|error| Error::io(&log_path, error))?;
        let log_err = log.try_clone().map_err(|error| Error::io(&log_path, error))?;
        let mut child = self
            .command()
            .args(args)
            .args(["--config", "server.toml"])
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(log)
            .stderr(log_err)
            .spawn()
            .map_err(|error| Error::msg(format!("could not run {}: {error}", self.binary.display())))?;
        if let (Some(text), Some(mut input)) = (stdin, child.stdin.take()) {
            let _ = writeln!(input, "{text}");
        }
        let status = child.wait().map_err(|error| Error::msg(error.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::msg(format!(
                "cs-server {} failed; see {}",
                args.join(" "),
                log_path.display()
            )))
        }
    }

    /// Start the server, logging to `server.log`:
    /// `cs-server run --config <run>/server.toml --ready-file <run>/cs-server.ready
    /// --stop-file <run>/cs-server.stop --set server.shutdown_countdown=0s`. Without `--stop-file`,
    /// the ready file is the last argument, which `--stop` checks before signalling.
    pub fn start(&self, method: StopMethod) -> Result<Realm, Error> {
        let log_path = self.run.join("server.log");
        let log = File::create(&log_path).map_err(|error| Error::io(&log_path, error))?;
        let log_err = log.try_clone().map_err(|error| Error::io(&log_path, error))?;
        let ready = self.run.join(READY_FILE);
        let stop_file = self.run.join(STOP_FILE);
        let mut command = self.command();
        command
            .args(["run", "--config"])
            .arg(self.run.join("server.toml"));
        if method == StopMethod::StopFile {
            command
                .arg("--ready-file")
                .arg(&ready)
                .arg("--stop-file")
                .arg(&stop_file)
                .args(["--set", "server.shutdown_countdown=0s"]);
        } else {
            command
                .args(["--set", "server.shutdown_countdown=0s"])
                .arg("--ready-file")
                .arg(&ready);
        }
        command.stdin(Stdio::null()).stdout(log).stderr(log_err);
        detach_from_console(&mut command, method);
        let child = command
            .spawn()
            .map_err(|error| Error::msg(format!("could not start {}: {error}", self.binary.display())))?;
        Ok(Realm {
            child,
            method,
            ready,
            stop_file,
            log: log_path,
        })
    }
}

/// Keep the terminal's Ctrl-C away from a server the tool stops itself: the tool forwards it.
fn detach_from_console(command: &mut Command, method: StopMethod) {
    #[cfg(unix)]
    {
        let _ = method;
        std::os::unix::process::CommandExt::process_group(command, 0);
    }
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if method == StopMethod::StopFile {
            std::os::windows::process::CommandExt::creation_flags(
                command,
                CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW,
            );
        }
    }
}

/// Start a program in its own process group, so the terminal's Ctrl-C does not reach it.
pub fn own_group(command: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0000_0200);
}

/// The running server, owned as a child process.
#[derive(Debug)]
pub struct Realm {
    pub child: Child,
    pub method: StopMethod,
    pub ready: PathBuf,
    pub stop_file: PathBuf,
    pub log: PathBuf,
}

impl Realm {
    /// Wait for the ready file and the login port in the server log.
    pub fn wait_ready(&mut self, timeout: Duration) -> Result<u16, Error> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.exited()?.is_some() {
                return Err(Error::msg(format!("server failed; see {}", self.log.display())));
            }
            if fs::metadata(&self.ready).is_ok_and(|metadata| metadata.len() > 0)
                && let Some(port) = fs::read_to_string(&self.log).ok().as_deref().and_then(login_port)
            {
                return Ok(port);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(Error::msg(format!(
            "server readiness timed out; see {}",
            self.log.display()
        )))
    }

    pub fn exited(&mut self) -> Result<Option<ExitStatus>, Error> {
        self.child
            .try_wait()
            .map_err(|error| Error::msg(format!("could not check the server: {error}")))
    }

    /// Ask the server to shut down cleanly; it keeps running until its saves finish.
    pub fn request_stop(&self) -> Result<(), Error> {
        match self.method {
            StopMethod::StopFile => request_stop_file(&self.stop_file),
            #[cfg(unix)]
            StopMethod::Signal => {
                let pid = rustix::process::Pid::from_child(&self.child);
                // The child is not yet reaped, so its PID cannot have been reused.
                rustix::process::kill_process(pid, rustix::process::Signal::TERM)
                    .map_err(|error| Error::msg(format!("could not signal the server: {error}")))
            }
            // The console's Ctrl-C reached the server too.
            #[cfg(windows)]
            StopMethod::Console => Ok(()),
        }
    }

    /// Wait for the server to exit.
    pub fn wait_exit(&mut self, timeout: Duration) -> Result<Option<ExitStatus>, Error> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.exited()? {
                return Ok(Some(status));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn request_stop_file(path: &Path) -> Result<(), Error> {
    File::create(path)
        .map(drop)
        .map_err(|error| Error::io(path, error))
}

/// The port of `login_address=Some(127.0.0.1:<port>)` in the server's ready line.
pub fn login_port(log: &str) -> Option<u16> {
    log.lines()
        .filter(|line| line.contains("cs-server ready"))
        .find_map(|line| {
            let (_, rest) = line.split_once("login_address=Some(127.0.0.1:")?;
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
}

/// `--stop` from another terminal: stop the realm a running playtest recorded.
pub fn stop_remote(run: &Path, method: StopMethod) -> Result<bool, Error> {
    let ready = run.join(READY_FILE);
    if !ready.exists() {
        return Ok(false);
    }
    match method {
        StopMethod::StopFile => {
            request_stop_file(&run.join(STOP_FILE))?;
            let deadline = Instant::now() + STOP_TIMEOUT;
            while ready.exists() {
                if Instant::now() >= deadline {
                    return Err(Error::msg("timed out waiting for the server to stop"));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(true)
        }
        #[cfg(unix)]
        StopMethod::Signal => signal_remote(&ready),
        #[cfg(windows)]
        StopMethod::Console => Err(Error::msg(
            "this cs-server has no --stop-file option, which a clean stop from another terminal needs; \
             press Ctrl-C in the playtest's terminal instead",
        )),
    }
}

/// SIGTERM to the server whose ready file this is, and wait for it to exit. Only a process whose
/// command line ends with `--ready-file <ready>` is signalled, even if its PID was reused.
#[cfg(target_os = "linux")]
fn signal_remote(ready: &Path) -> Result<bool, Error> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

    let Some(pid) = fs::read_to_string(ready)
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .and_then(Pid::from_raw)
    else {
        return Ok(false);
    };
    let Ok(process) = pidfd_open(pid, PidfdFlags::empty()) else {
        return Ok(false);
    };
    let cmdline = fs::read(format!("/proc/{}/cmdline", pid.as_raw_nonzero())).unwrap_or_default();
    if !command_line_ends_with(&cmdline, ready) {
        return Err(Error::msg("the saved PID does not belong to this realm"));
    }
    pidfd_send_signal(&process, Signal::TERM)
        .map_err(|error| Error::msg(format!("could not signal the server: {error}")))?;
    let timeout = Timespec {
        tv_sec: STOP_TIMEOUT.as_secs().try_into().unwrap_or(i64::MAX),
        tv_nsec: 0,
    };
    let mut fds = [PollFd::new(&process, PollFlags::IN)];
    match poll(&mut fds, Some(&timeout)) {
        Ok(0) => Err(Error::msg("timed out waiting for the server to stop")),
        Ok(_) => Ok(true),
        Err(error) => Err(Error::msg(format!("could not wait for the server: {error}"))),
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn signal_remote(_ready: &Path) -> Result<bool, Error> {
    Err(Error::msg(
        "this cs-server has no --stop-file option; press Ctrl-C in the playtest's terminal instead",
    ))
}

/// Whether a NUL-separated command line ends with `--ready-file <ready>`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn command_line_ends_with(cmdline: &[u8], ready: &Path) -> bool {
    let args: Vec<&[u8]> = cmdline
        .strip_suffix(b"\0")
        .unwrap_or(cmdline)
        .split(|byte| *byte == 0)
        .collect();
    let expected: [&[u8]; 2] = [b"--ready-file", OsStr::as_encoded_bytes(ready.as_os_str())];
    args.len() >= 2 && args.get(args.len() - 2..) == Some(&expected[..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_046_reads_the_login_port_from_the_ready_line() {
        let log = "2026-12-08T10:00:00Z INFO cs_server: loading\n\
                   2026-12-08T10:00:01Z INFO cs_server::server: cs-server ready realm=playtest \
                   login_address=Some(127.0.0.1:40123) status_socket=None\n";
        assert_eq!(login_port(log), Some(40123));
        assert_eq!(login_port("cs-server ready login_address=None\n"), None);
        assert_eq!(login_port("login_address=Some(127.0.0.1:5) elsewhere\n"), None);
    }

    #[test]
    fn tst_046_stop_file_is_used_when_the_server_offers_it() {
        let help = "Usage: cs-server run [OPTIONS]\n      --ready-file <PATH>\n      --stop-file <PATH>\n";
        assert_eq!(StopMethod::choose(help), StopMethod::StopFile);
        let older = "Usage: cs-server run [OPTIONS]\n      --ready-file <PATH>\n";
        assert_ne!(StopMethod::choose(older), StopMethod::StopFile);
        for method in [StopMethod::choose(help), StopMethod::choose(older)] {
            assert_eq!(StopMethod::from_name(method.name()), Some(method));
        }
    }

    #[test]
    fn tst_046_only_the_server_of_this_ready_file_is_signalled() {
        let ready = Path::new("/state/run.ab12/cs-server.ready");
        let ours =
            b"/bin/cs-server\0run\0--config\0server.toml\0--ready-file\0/state/run.ab12/cs-server.ready\0";
        assert!(command_line_ends_with(ours, ready));
        let other = b"/bin/cs-server\0run\0--ready-file\0/state/run.ff00/cs-server.ready\0";
        assert!(!command_line_ends_with(other, ready));
        assert!(!command_line_ends_with(b"/usr/bin/sleep\0ten\0", ready));
        assert!(!command_line_ends_with(b"", ready));
    }

    #[test]
    fn tst_046_remote_stop_writes_the_stop_file_and_waits_for_the_ready_file() {
        let dir = tempfile::tempdir().unwrap();
        // No ready file: no running realm.
        assert!(!stop_remote(dir.path(), StopMethod::StopFile).unwrap());
        assert!(!dir.path().join(STOP_FILE).exists());

        fs::write(dir.path().join(READY_FILE), "1\n").unwrap();
        let run = dir.path().to_owned();
        // A stand-in server: removes its ready file once the stop file appears.
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !run.join(STOP_FILE).exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            let asked = run.join(STOP_FILE).exists();
            fs::remove_file(run.join(READY_FILE)).unwrap();
            asked
        });
        assert!(stop_remote(dir.path(), StopMethod::StopFile).unwrap());
        assert!(server.join().unwrap(), "no stop file was written");
        assert!(!dir.path().join(READY_FILE).exists());
    }

    #[test]
    fn tst_046_a_missing_server_binary_is_reported_with_its_logs_in_the_run_folder() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server {
            binary: dir.path().join("no-such-server"),
            run: dir.path().to_owned(),
        };
        assert_eq!(server.command().get_current_dir(), Some(dir.path()));
        assert_eq!(server.run_help(), "");
        let error = server.admin(&["account", "create"], Some("secret")).unwrap_err();
        assert!(error.to_string().starts_with("could not run "), "{error}");
        assert!(error.to_string().contains("no-such-server"), "{error}");
        assert!(dir.path().join("admin.log").exists());
        for method in [StopMethod::StopFile, StopMethod::choose("")] {
            let error = server.start(method).unwrap_err();
            assert!(error.to_string().starts_with("could not start "), "{error}");
            assert!(dir.path().join("server.log").exists());
        }
        let elsewhere = Server {
            binary: dir.path().join("no-such-server"),
            run: dir.path().join("absent"),
        };
        assert!(
            elsewhere
                .admin(&["migrate"], None)
                .unwrap_err()
                .to_string()
                .contains("admin.log")
        );
        assert!(
            elsewhere
                .start(StopMethod::StopFile)
                .unwrap_err()
                .to_string()
                .contains("server.log")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn tst_046_remote_signal_skips_a_gone_server_and_refuses_another_process() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join(READY_FILE);
        // Not a PID: nothing to signal.
        fs::write(&ready, "starting\n").unwrap();
        assert!(!stop_remote(dir.path(), StopMethod::Signal).unwrap());
        // A PID no process has: the server is already gone.
        fs::write(&ready, format!("{}\n", i32::MAX)).unwrap();
        assert!(!stop_remote(dir.path(), StopMethod::Signal).unwrap());
        // A live process whose command line does not name this ready file (the test itself) is
        // never signalled.
        fs::write(&ready, format!("{}\n", std::process::id())).unwrap();
        let error = stop_remote(dir.path(), StopMethod::Signal).unwrap_err();
        assert_eq!(error.to_string(), "the saved PID does not belong to this realm");
        assert!(!dir.path().join(STOP_FILE).exists());
    }
}
