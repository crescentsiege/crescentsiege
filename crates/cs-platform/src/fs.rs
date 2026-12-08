//! Portable file names and atomic replacement (PLAT-032, PLAT-033).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{self, Path};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Checks a single engine-created file name for portability across supported OSes.
pub fn validate_file_name(name: &str) -> io::Result<()> {
    let valid = !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
        && !name.ends_with('.')
        && !is_reserved_windows_name(name);
    if !valid {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid engine file name {name:?}"),
        ));
    }
    Ok(())
}

pub(crate) fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    matches!(stem, "con" | "prn" | "aux" | "nul")
        || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
}

pub(crate) fn validate_utf8_path(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a nonempty UTF-8 path without NULs",
            )
        })
}

/// Writes, flushes and syncs a sibling temporary file, then renames it over
/// the destination. The destination's parent directory must already exist.
pub fn atomic_write(destination: impl AsRef<Path>, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with_staged_hook(destination, bytes, || {})
}

/// Gives crash tests a synchronization point after the temporary file is
/// durable and before it replaces the destination.
#[doc(hidden)]
pub fn atomic_write_with_staged_hook(
    destination: impl AsRef<Path>,
    bytes: &[u8],
    staged: impl FnOnce(),
) -> io::Result<()> {
    let destination = destination.as_ref();
    let input = validate_utf8_path(destination)?;
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| input.ends_with(name))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a file path"))?;
    validate_file_name(name)?;
    let destination = path::absolute(destination)?;
    validate_utf8_path(&destination)?;
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a file path"))?;

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    for _ in 0..128 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".cs-write-{}-{sequence:x}.tmp", std::process::id());
        if temp_name == name {
            continue;
        }
        let mut temporary = match tempfile::Builder::new()
            .prefix(&temp_name)
            .rand_bytes(0)
            .make_in(parent, |path| options.open(path))
        {
            Ok(temporary) => temporary,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        temporary.write_all(bytes)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        let (file, mut temp_path) = temporary.into_parts();
        drop(file);
        staged();
        fs::rename(&temp_path, &destination)?;
        temp_path.disable_cleanup(true);
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve a sibling temporary file",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test] // PLAT-032: the new bytes are staged beside the file and renamed over it.
    fn plat_032_atomic_write_stages_a_sibling_and_renames_it_over_the_file() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("settings.toml");
        atomic_write(&target, b"old").unwrap();
        assert_eq!(entries(root.path()), ["settings.toml"]);

        let mut staged = None;
        atomic_write_with_staged_hook(&target, b"new", || {
            let names = entries(root.path());
            let temporary = names
                .iter()
                .find(|name| name.as_str() != "settings.toml")
                .unwrap()
                .clone();
            staged = Some((
                fs::read(&target).unwrap(),
                fs::read(root.path().join(&temporary)).unwrap(),
                names.len(),
            ));
        })
        .unwrap();
        assert_eq!(staged, Some((b"old".to_vec(), b"new".to_vec(), 2)));
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(entries(root.path()), ["settings.toml"]);

        assert!(atomic_write(root.path().join("missing").join("a.toml"), b"x").is_err());
        assert_eq!(entries(root.path()), ["settings.toml"]);
    }

    #[test] // PLAT-033: engine-created names use only [a-z0-9._-] and avoid reserved device names.
    fn plat_033_engine_file_names_use_only_portable_characters() {
        for name in ["client.toml", "crash-2026-01-02.txt", "a_b.0", "current"] {
            assert!(validate_file_name(name).is_ok(), "rejected {name:?}");
        }
        for name in [
            "Client.toml",
            "café",
            "a b",
            "a/b",
            "a\\b",
            "a:b",
            "trailing.",
            "",
            "aux.log",
            "com3",
        ] {
            assert!(validate_file_name(name).is_err(), "accepted {name:?}");
        }
        let root = tempfile::tempdir().unwrap();
        assert!(atomic_write(root.path().join("Settings.toml"), b"x").is_err());
        assert!(entries(root.path()).is_empty());
    }
}
