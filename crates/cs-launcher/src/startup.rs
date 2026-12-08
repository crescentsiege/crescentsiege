//! The start sequence shared by the window, headless mode and tests (LCH-020).
//!
//! 1. Take the launcher lock, or hand the argument to the running launcher
//!    (LCH-004). A self-update replacement waits for its predecessor instead
//!    (LCH-024).
//! 2. Check for a launcher update and, when one is swapped in, restart
//!    (LCH-020 step 1, LCH-024).
//! 3. Register for realm links and files outside portable mode (LCH-010).
//!
//! The caller then refreshes realms and updates the selected realm's client
//! build and content (LCH-011, LCH-020 step 2).

use std::ffi::OsString;
use std::io;

use semver::Version;

use crate::desktop::{DesktopRegistration, Registered, register_at_start};
use crate::files::LauncherFiles;
use crate::instance::{OpenRequest, Start, start, start_replacement};
use crate::realms::Launcher;
use crate::update::UpdateError;
use crate::update::launcher::{BuildHost, Installation, SelfUpdate};

/// Step 1: take the lock, or forward `request` to the launcher that holds it.
pub fn acquire(files: LauncherFiles, request: OpenRequest, replacement: bool) -> io::Result<Start> {
    if replacement {
        tracing::info!("waiting for the previous launcher to exit");
        start_replacement(files, request)
    } else {
        start(files, &request)
    }
}

/// What a primary launcher knows about itself at start.
#[derive(Debug)]
pub struct Startup<'a> {
    /// The launcher's own build host (LCH-002), if it has one.
    pub build_host: Option<&'a BuildHost>,
    /// The running program, or why it could not be found.
    pub installation: &'a io::Result<Installation>,
    /// The running launcher's version.
    pub version: &'a Version,
    /// The arguments a restarted launcher receives (LCH-024).
    pub arguments: &'a [OsString],
    /// Whether this process is a self-update replacement.
    pub replacement: bool,
    /// Where to register for links and files; `None` off Linux (LCH-010).
    pub desktop: Option<&'a DesktopRegistration>,
}

/// The outcome of steps 2 and 3.
#[derive(Debug)]
pub struct Started {
    pub self_update: Result<SelfUpdate, UpdateError>,
    /// LCH-010's registration.
    pub registration: Registered,
}

impl Started {
    /// After a restart the caller exits, releasing the lock to its replacement.
    pub fn restarted(&self) -> bool {
        matches!(self.self_update, Ok(SelfUpdate::Restarted(_)))
    }
}

impl Startup<'_> {
    /// Steps 2 and 3 for a primary launcher, before it handles any request or
    /// starts any client. A restarting launcher does not register: its
    /// replacement does.
    pub fn run(&self, launcher: &Launcher<'_>) -> Started {
        let self_update = self.self_update(launcher);
        match &self_update {
            Ok(SelfUpdate::Restarted(version)) => {
                tracing::info!(%version, "restarting to apply launcher update");
                return Started {
                    self_update,
                    registration: Registered::Skipped,
                };
            }
            Ok(SelfUpdate::InstallManually { version, error }) => {
                tracing::warn!(%version, %error, "launcher update must be installed manually");
            }
            Ok(SelfUpdate::Current) => {}
            Err(error) => tracing::warn!(%error, "launcher update failed"),
        }
        let registration = match self.installation {
            Ok(installation) => register_at_start(launcher.files(), installation.executable(), self.desktop),
            Err(error) => {
                if self.desktop.is_none() || launcher.files().platform().is_portable() {
                    Registered::Skipped
                } else {
                    tracing::warn!(%error, "could not find the launcher to register it");
                    Registered::Failed
                }
            }
        };
        Started {
            self_update,
            registration,
        }
    }

    fn self_update(&self, launcher: &Launcher<'_>) -> Result<SelfUpdate, UpdateError> {
        if self.build_host.is_none() && !self.replacement {
            return Ok(SelfUpdate::Current);
        }
        tracing::info!("checking for a launcher update");
        let installation = self
            .installation
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        if self.replacement
            && let Err(error) = installation.cleanup_old()
        {
            tracing::warn!(%error, "could not remove previous launcher");
        }
        launcher.check_self_update(self.build_host, installation, self.version, self.arguments)
    }
}
