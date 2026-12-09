use std::{
    fmt::Display,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::Path,
};

use cs_pack_core::shown;

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) trait Context<T> {
    fn context(self, label: impl Display) -> Result<T>;

    fn at(self, path: &Path) -> Result<T>
    where
        Self: Sized,
    {
        self.context(shown(path))
    }
}

impl<T, E: Display> Context<T> for std::result::Result<T, E> {
    fn context(self, label: impl Display) -> Result<T> {
        self.map_err(|error| format!("{label}: {error}").into())
    }
}

pub(crate) fn check_file(metadata: &Metadata, max: u64) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    check_size(metadata.len(), max)
}

pub(crate) fn check_size(size: u64, max: u64) -> io::Result<()> {
    if size > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file is {size} bytes, exceeding the configured limit of {max} bytes"),
        ));
    }
    Ok(())
}

pub(crate) fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    read_optional(path, max)?.ok_or_else(|| format!("{}: file does not exist", shown(path)).into())
}

pub(crate) fn read_optional(path: &Path, max: u64) -> Result<Option<Vec<u8>>> {
    match fs::metadata(path) {
        Ok(metadata) => check_file(&metadata, max).at(path)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).at(path),
    }
    let file = File::open(path).at(path)?;
    read_open(&file, path, max).map(Some)
}

pub(crate) fn read_open(file: &File, path: &Path, max: u64) -> Result<Vec<u8>> {
    check_file(&file.metadata().at(path)?, max).at(path)?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .at(path)?;
    check_size(bytes.len() as u64, max).at(path)?;
    Ok(bytes)
}

pub(crate) fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = stage(path, bytes)?;
    temp.persist(path).map_err(|error| error.error).at(path)?;
    Ok(())
}

pub(crate) fn stage(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let mut temp = tempfile::NamedTempFile::new_in(parent(path)).at(path)?;
    temp.write_all(bytes).at(path)?;
    temp.as_file().sync_all().at(path)?;
    Ok(temp)
}

pub(crate) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}
