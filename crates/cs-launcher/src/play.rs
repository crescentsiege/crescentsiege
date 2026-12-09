//! LCH-004 and LCH-030 client supervision under the primary launcher lock.

use std::fmt::Debug;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cs_pack_core::RealmId;
use cs_platform::fs::atomic_write;
use url::Url;

use crate::TimeSource;
use crate::crash::{CrashDecision, CrashReports};
use crate::instance::REPLACEMENT_ENV;
use crate::realms::Launcher;
use crate::settings::OnPlay;
use crate::update::UpdateError;

const TOKEN_LIFETIME: Duration = Duration::from_secs(60);
const EXIT_POLL: Duration = Duration::from_millis(20);

pub trait ClientProcess: Debug + Send {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
}

impl ClientProcess for Child {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        Child::try_wait(self)
    }
}

pub trait ClientSpawner {
    fn spawn(&self, command: &mut Command) -> io::Result<Box<dyn ClientProcess>>;
}

#[derive(Debug)]
pub struct SystemClientSpawner;

impl ClientSpawner for SystemClientSpawner {
    fn spawn(&self, command: &mut Command) -> io::Result<Box<dyn ClientProcess>> {
        Ok(Box::new(crate::spawn::spawn(command)?))
    }
}

#[derive(Debug)]
pub enum ClientEvent {
    Exited {
        realm: RealmId,
        status: ExitStatus,
        crash: io::Result<Option<CrashDecision>>,
    },
    MonitorError {
        realm: RealmId,
        error: io::Error,
    },
}

#[derive(Debug)]
pub(crate) struct RunningClient {
    keep_alive: Option<SyncSender<Monitor>>,
    worker: Option<JoinHandle<()>>,
    updates: Receiver<io::Result<ExitStatus>>,
    reports: CrashReports,
    crash_url: Option<Url>,
}

impl Drop for RunningClient {
    fn drop(&mut self) {
        self.keep_alive.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Launcher<'_> {
    /// Play the installed current build and return the window action. Keep polling
    /// clients and handoffs in the same primary session even after closing its window.
    /// Use the accepted realm's crash URL for reports from this launch.
    pub fn play(
        &mut self,
        id: &RealmId,
        os_language: Option<&str>,
        spawner: &dyn ClientSpawner,
        clock: impl TimeSource + 'static,
    ) -> Result<OnPlay, UpdateError> {
        let (client, crash_url) = self.current_for_play(id)?;
        let platform = self.files().platform();
        let reports = CrashReports::snapshot(platform.logs());
        let mut command = Command::new(&client.executable);
        command.env_remove(REPLACEMENT_ENV);
        command.args(["--realm", id.as_str()]);
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let digits = hex::encode(random);
        command.args([
            "--launch-token",
            &digits,
            "--lang",
            self.settings().effective_language(os_language),
        ]);
        if platform.is_portable() {
            let install = platform
                .settings()
                .parent()
                .ok_or(UpdateError::Invalid("invalid portable folder"))?;
            command.arg("--portable").arg(install);
        }

        let path = self.files().realm_cache(id)?.launch_token();
        atomic_write(&path, digits.as_bytes())?;
        let token = LaunchToken(Some(path));
        if let Some(bin) = client.executable.parent() {
            command.current_dir(bin);
        }

        let (keep_alive, jobs) = mpsc::sync_channel::<Monitor>(1);
        let (send, updates) = mpsc::channel();
        let clock = Arc::new(clock);
        let monitor_clock = Arc::clone(&clock);
        let worker = thread::Builder::new()
            .name("launcher-play".into())
            .spawn(move || {
                if let Ok(monitor) = jobs.recv() {
                    monitor.run(&monitor_clock, &jobs, send);
                }
            })?;
        let mut running = RunningClient {
            keep_alive: Some(keep_alive),
            worker: Some(worker),
            updates,
            reports,
            crash_url,
        };
        let process = spawner.spawn(&mut command)?;
        let expires = clock.elapsed().saturating_add(TOKEN_LIFETIME);
        running
            .keep_alive
            .as_ref()
            .ok_or(UpdateError::Worker)?
            .send(Monitor {
                process,
                token,
                expires,
            })
            .map_err(|_| UpdateError::Worker)?;
        if self.has_running_clients() {
            // The reports share one logs folder and the current writer does
            // not identify the originating process.
            running.reports.shared();
            for running in self.playing.values_mut() {
                running.reports.shared();
            }
        }
        self.playing.insert(id.clone(), running);
        Ok(self.settings().on_play)
    }

    /// Collect exit and crash decisions. Token cleanup runs independently of
    /// this poll, including while the window or a network operation is busy.
    pub fn poll_clients(&mut self) -> Vec<ClientEvent> {
        let mut events = Vec::new();
        let allow_insecure_hosts = self.allow_insecure_hosts();
        self.playing.retain(|realm, client| {
            loop {
                match client.updates.try_recv() {
                    Ok(Ok(status)) => {
                        let crash = if is_crash(status) {
                            client
                                .reports
                                .offer(client.crash_url.take(), allow_insecure_hosts)
                        } else {
                            Ok(None)
                        };
                        events.push(ClientEvent::Exited {
                            realm: realm.clone(),
                            status,
                            crash,
                        });
                        return false;
                    }
                    Ok(Err(error)) => events.push(ClientEvent::MonitorError {
                        realm: realm.clone(),
                        error,
                    }),
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => {
                        events.push(ClientEvent::MonitorError {
                            realm: realm.clone(),
                            error: io::Error::other("client monitor terminated"),
                        });
                        return false;
                    }
                }
            }
        });
        events
    }
}

struct Monitor {
    process: Box<dyn ClientProcess>,
    token: LaunchToken,
    expires: Duration,
}

impl Monitor {
    fn run(
        mut self,
        clock: &dyn TimeSource,
        stop: &Receiver<Self>,
        updates: mpsc::Sender<io::Result<ExitStatus>>,
    ) {
        let mut reported_wait_error = false;
        let mut reported_token_error = false;
        loop {
            let status = self.process.try_wait();
            let remaining = self.expires.saturating_sub(clock.elapsed());
            if remaining.is_zero() || matches!(status, Ok(Some(_))) {
                match self.token.remove() {
                    Ok(()) => reported_token_error = false,
                    Err(error) if !reported_token_error => {
                        let _ = updates.send(Err(error));
                        reported_token_error = true;
                    }
                    Err(_) => {}
                }
            }
            match status {
                Ok(Some(status)) => {
                    let _ = updates.send(Ok(status));
                    return;
                }
                Ok(None) => reported_wait_error = false,
                Err(error) if !reported_wait_error => {
                    let _ = updates.send(Err(error));
                    reported_wait_error = true;
                }
                Err(_) => {}
            }
            let wait = if remaining.is_zero() {
                EXIT_POLL
            } else {
                remaining.min(EXIT_POLL)
            };
            if !matches!(stop.recv_timeout(wait), Err(mpsc::RecvTimeoutError::Timeout)) {
                return;
            }
        }
    }
}

#[derive(Debug)]
struct LaunchToken(Option<PathBuf>);

impl LaunchToken {
    fn remove(&mut self) -> io::Result<()> {
        if let Some(path) = &self.0 {
            match fs::remove_file(path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => self.0 = None,
            }
        }
        Ok(())
    }
}

impl Drop for LaunchToken {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

fn is_crash(status: ExitStatus) -> bool {
    if status.code() == Some(101) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal().is_some()
    }
    #[cfg(windows)]
    {
        status.code().is_some_and(|code| {
            let code = code as u32;
            code >= 0xc000_0000 || matches!(code, 0x8000_0001 | 0x8000_0003 | 0x8000_0004)
        })
    }
    #[cfg(not(any(unix, windows)))]
    false
}
