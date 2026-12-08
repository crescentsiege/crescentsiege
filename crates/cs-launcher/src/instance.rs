//! LCH-004 file handoff. Only the primary holds the OS lock in launcher.lock.
//! A secondary atomically publishes launcher-open/<16 random hex digits>.txt
//! with a UTF-8 csrealm link, an absolute file path, or zero bytes to request
//! focus. The primary polls once per second, invokes the handler for each
//! published file and deletes it afterward. Temporary files are ignored.
//! The lock file stays on disk so every start locks the same file.

use std::ffi::OsStr;
use std::fs::{self, DirEntry, File, OpenOptions, ReadDir, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cs_platform::clock::TimeSource;
use cs_platform::fs::atomic_write;

use crate::{files::LauncherFiles, read_bounded};

const MAX_ARGUMENT_BYTES: usize = 128 * 1024;
pub(crate) const REPLACEMENT_ENV: &str = "CS_LAUNCHER_REPLACEMENT";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpenRequest {
    Focus,
    File(PathBuf),
    Link(String),
}

impl OpenRequest {
    pub fn from_argument(argument: Option<&OsStr>) -> io::Result<Self> {
        let Some(argument) = argument.filter(|argument| !argument.is_empty()) else {
            return Ok(Self::Focus);
        };
        let argument = argument.to_str().ok_or_else(invalid_argument)?;
        if argument.len() > MAX_ARGUMENT_BYTES || argument.contains('\0') {
            return Err(invalid_argument());
        }
        if is_link(argument) {
            return Ok(Self::Link(argument.to_owned()));
        }
        // A desktop entry's `%u` may pass a local file as a `file:` URL (LCH-010).
        if is_file_url(argument) {
            let path = url::Url::parse(argument)
                .ok()
                .and_then(|url| url.to_file_path().ok())
                .filter(|path| path.is_absolute())
                .ok_or_else(invalid_argument)?;
            return Ok(Self::File(path));
        }
        Ok(Self::File(std::path::absolute(argument)?))
    }

    fn encode(&self) -> io::Result<&str> {
        let text = match self {
            Self::Focus => "",
            Self::File(path) if path.is_absolute() => path.to_str().ok_or_else(invalid_argument)?,
            Self::Link(link) if is_link(link) => link,
            _ => return Err(invalid_argument()),
        };
        if text.len() > MAX_ARGUMENT_BYTES || text.contains('\0') {
            return Err(invalid_argument());
        }
        Ok(text)
    }

    fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_ARGUMENT_BYTES {
            return Err(invalid_argument());
        }
        let text = str::from_utf8(bytes).map_err(io::Error::other)?;
        if !text.is_empty() && !is_link(text) && !Path::new(text).is_absolute() {
            return Err(invalid_argument());
        }
        Self::from_argument(Some(OsStr::new(text)))
    }
}

fn is_link(argument: &str) -> bool {
    argument
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("csrealm"))
}

fn is_file_url(argument: &str) -> bool {
    argument
        .get(.."file:".len())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
}

fn invalid_argument() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid launcher open argument")
}

#[derive(Debug)]
pub enum Start {
    Primary {
        instance: PrimaryInstance,
        initial: Option<OpenRequest>,
    },
    Forwarded,
}

#[derive(Debug)]
pub struct PrimaryInstance {
    files: LauncherFiles,
    _lock: File,
    next_poll: Duration,
}

/// Take the lock, or hand off the initial argument to its current owner.
pub fn start(files: LauncherFiles, request: &OpenRequest) -> io::Result<Start> {
    let lock = open_lock(&files)?;
    match lock.try_lock() {
        Ok(()) => Ok(primary(files, lock, Some(request.clone()))),
        Err(TryLockError::WouldBlock) => {
            publish_handoff(&files.handoffs(), request)?;
            // If the old primary exited during publication, drain the queue
            // as the new primary. The initial request is already queued.
            match lock.try_lock() {
                Ok(()) => Ok(primary(files, lock, None)),
                Err(TryLockError::WouldBlock) => Ok(Start::Forwarded),
                Err(TryLockError::Error(error)) => Err(error),
            }
        }
        Err(TryLockError::Error(error)) => Err(error),
    }
}

/// The updater's replacement owns its initial argument. It waits for the
/// predecessor's lock and never writes that argument to the handoff directory.
pub fn start_replacement(files: LauncherFiles, request: OpenRequest) -> io::Result<Start> {
    let lock = open_lock(&files)?;
    lock.lock()?;
    Ok(primary(files, lock, Some(request)))
}

/// Returns whether this process was started by the self-updater.
pub fn is_replacement() -> bool {
    std::env::var_os(REPLACEMENT_ENV).is_some_and(|value| value == "1")
}

fn open_lock(files: &LauncherFiles) -> io::Result<File> {
    fs::create_dir_all(files.settings_dir())?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(files.lock())
}

fn primary(files: LauncherFiles, lock: File, initial: Option<OpenRequest>) -> Start {
    Start::Primary {
        instance: PrimaryInstance {
            files,
            _lock: lock,
            next_poll: Duration::ZERO,
        },
        initial,
    }
}

fn publish_handoff(dir: &Path, request: &OpenRequest) -> io::Result<()> {
    let text = request.encode()?;
    fs::create_dir_all(dir)?;
    loop {
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let path = dir.join(format!("{}.txt", hex::encode(random)));
        if !path.try_exists()? {
            return atomic_write(path, text.as_bytes());
        }
    }
}

impl PrimaryInstance {
    pub fn files(&self) -> &LauncherFiles {
        &self.files
    }

    pub(crate) fn handoffs_due(&mut self, clock: &dyn TimeSource) -> io::Result<Option<ReadDir>> {
        let now = clock.elapsed();
        if now < self.next_poll {
            return Ok(None);
        }
        self.next_poll = now.saturating_add(Duration::from_secs(1));
        match fs::read_dir(self.files.handoffs()) {
            Ok(entries) => Ok(Some(entries)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub(crate) fn read_handoff(entry: DirEntry) -> io::Result<Option<(PathBuf, io::Result<OpenRequest>)>> {
    let name = entry.file_name();
    let valid = name
        .to_str()
        .and_then(|name| name.strip_suffix(".txt"))
        .is_some_and(|stem| {
            stem.len() == 16
                && stem
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        });
    if !valid || !entry.file_type()?.is_file() {
        return Ok(None);
    }
    let path = entry.path();
    let bytes = read_bounded(&path, MAX_ARGUMENT_BYTES)?;
    Ok(Some((path, OpenRequest::decode(&bytes))))
}
