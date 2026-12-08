//! Where the playtest keeps its state (PLAT-030), and the file links it makes.
//!
//! - Runs, the lock and the pointer to the running realm: `<logs>/playtest/`, so every run's logs sit in
//!   the logs folder.
//! - Packed assets: `<content cache>/_playtest/<key>/`. The leading `_` keeps the name apart from realm
//!   folders (PLAT-031), whose IDs never start with one.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::Error;

#[derive(Debug)]
pub struct Folders {
    pub state: PathBuf,
    pub cache: PathBuf,
}

impl Folders {
    pub fn discover() -> io::Result<Self> {
        let paths = cs_platform::paths::Paths::discover()?;
        Ok(Self {
            state: paths.logs().join("playtest"),
            cache: paths.cache().join("_playtest"),
        })
    }

    /// The file naming the running realm's run folder and how to stop it.
    pub fn current(&self) -> PathBuf {
        self.state.join("current.toml")
    }
}

/// Create a folder (and its parents) readable only by this user on Unix.
pub fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Create a new `run.<random>` folder.
pub fn new_run(state: &Path) -> Result<PathBuf, Error> {
    for _ in 0..16 {
        let path = state.join(format!("run.{}", crate::random_hex(4)?));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Error::io(&path, error)),
        }
    }
    Err(Error::msg("could not create a run folder"))
}

/// Holds the state folder's lock for the life of the playtest.
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] File);

pub fn lock(state: &Path) -> Result<Lock, Error> {
    let path = state.join("lock");
    let file = File::create(&path).map_err(|error| Error::io(&path, error))?;
    match file.try_lock() {
        Ok(()) => Ok(Lock(file)),
        Err(fs::TryLockError::WouldBlock) => Err(Error::msg(format!(
            "another playtest is running or starting in {}",
            state.display()
        ))),
        Err(fs::TryLockError::Error(error)) => Err(Error::io(&path, error)),
    }
}

/// Write a file through a temporary file in the same folder (PLAT-032).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let staged = path.with_extension("tmp");
    let result = File::create(&staged)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&staged, path));
    result.map_err(|error| Error::io(path, error))
}

/// Make `link` show the folder `target`, replacing what was there. Unix uses a symbolic link.
/// Windows needs a privilege for those, so it mirrors the tree with hard links, or copies where
/// a hard link is refused (another volume).
pub fn link_dir(target: &Path, link: &Path) -> Result<(), Error> {
    remove_any(link)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|error| Error::io(link, error))
    }
    #[cfg(not(unix))]
    {
        mirror_tree(target, link)
    }
}

/// Make `link` show the file `target`: a symbolic link on Unix, a hard link or copy elsewhere.
pub fn link_file(target: &Path, link: &Path) -> Result<(), Error> {
    remove_any(link)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).map_err(|error| Error::io(link, error))
    }
    #[cfg(not(unix))]
    {
        hard_link_or_copy(target, link)
    }
}

#[cfg(not(unix))]
fn mirror_tree(source: &Path, destination: &Path) -> Result<(), Error> {
    fs::create_dir_all(destination).map_err(|error| Error::io(destination, error))?;
    for entry in fs::read_dir(source).map_err(|error| Error::io(source, error))? {
        let entry = entry.map_err(|error| Error::io(source, error))?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        if from.is_dir() {
            mirror_tree(&from, &to)?;
        } else {
            hard_link_or_copy(&from, &to)?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn hard_link_or_copy(target: &Path, link: &Path) -> Result<(), Error> {
    if fs::hard_link(target, link).is_ok() {
        return Ok(());
    }
    fs::copy(target, link)
        .map(drop)
        .map_err(|error| Error::io(link, error))
}

/// Remove a link, file or folder tree; a missing path is fine.
pub fn remove_any(path: &Path) -> Result<(), Error> {
    let result = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path),
        // A symbolic link to a folder is removed as a folder on Windows.
        Ok(_) => fs::remove_file(path).or_else(|_| fs::remove_dir(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    };
    result.map_err(|error| Error::io(path, error))
}

/// Copy a folder tree, keeping symbolic links as links on Unix.
pub fn copy_tree(source: &Path, destination: &Path) -> Result<(), Error> {
    private_dir(destination).map_err(|error| Error::io(destination, error))?;
    for entry in fs::read_dir(source).map_err(|error| Error::io(source, error))? {
        let entry = entry.map_err(|error| Error::io(source, error))?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| Error::io(&from, error))?;
        if kind.is_symlink() {
            #[cfg(unix)]
            {
                let target = fs::read_link(&from).map_err(|error| Error::io(&from, error))?;
                std::os::unix::fs::symlink(target, &to).map_err(|error| Error::io(&to, error))?;
                continue;
            }
        }
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|error| Error::io(&to, error))?;
        }
    }
    Ok(())
}
