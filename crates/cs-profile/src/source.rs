//! Where profile files come from: [`ProfileSource`], read by asset ID (PKG-010) so the package resolver can
//! implement it later, plus [`FolderSource`] (a package laid out as a folder, for development and tests) and
//! [`MemorySource`] (in memory, for tests and fuzzing).

use std::collections::BTreeMap;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use cs_formats::table::ids::is_valid_asset_id;

/// Deepest folder nesting [`FolderSource`] walks.
const MAX_FOLDER_DEPTH: usize = 16;

/// Why a source could not list or read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SourceError {
    /// No asset with this ID.
    #[error("`{0}` does not exist")]
    NotFound(String),
    /// Not a valid asset ID or prefix (PKG-010), or a file whose path is not one.
    #[error("`{0}` is not a valid asset ID (PKG-010)")]
    InvalidAssetId(String),
    /// The asset is larger than the caller's limit.
    #[error("`{id}` is {len} bytes; the limit is {max}")]
    TooLarge {
        /// The asset.
        id: String,
        /// Its size.
        len: u64,
        /// The limit.
        max: usize,
    },
    /// An I/O or backend error.
    #[error("`{id}`: {message}")]
    Io {
        /// The asset or prefix.
        id: String,
        /// What went wrong.
        message: String,
    },
}

/// Read access to a package's assets by asset ID.
pub trait ProfileSource {
    /// Whether all mounted assets are visible for reference validation. Builders defer this to release composition.
    fn is_complete(&self) -> bool {
        true
    }

    /// Whether client assets are in scope for reference validation.
    fn includes_client_assets(&self) -> bool {
        true
    }

    /// Whether the release declares this asset outside the program's role-filtered view.
    fn is_excluded(&self, _id: &str) -> bool {
        false
    }

    /// The kind reported by a composed package manifest, if available.
    fn asset_kind(&self, _id: &str) -> Option<cs_pack_core::AssetKind> {
        None
    }

    /// Every asset ID that starts with `prefix`, sorted. `prefix` is empty or ends with `/`
    /// (`"profile/"`, `"profile/tables/"`).
    ///
    /// # Errors
    /// An invalid prefix or a backend error.
    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError>;

    /// The bytes of one asset, refusing assets larger than `max_bytes` without reading them where the
    /// backend allows.
    ///
    /// # Errors
    /// [`SourceError::NotFound`], [`SourceError::TooLarge`], an invalid ID or a backend error.
    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError>;
}

fn check_prefix(prefix: &str) -> Result<(), SourceError> {
    let ok = prefix.is_empty()
        || prefix
            .strip_suffix('/')
            .is_some_and(|p| is_valid_asset_id(p) && p.len() < cs_formats::table::ids::MAX_ASSET_ID_LEN);
    if ok {
        Ok(())
    } else {
        Err(SourceError::InvalidAssetId(prefix.to_owned()))
    }
}

/// Assets in memory, keyed by asset ID.
#[derive(Debug, Clone, Default)]
pub struct MemorySource {
    defer_references: bool,
    assets: BTreeMap<String, Vec<u8>>,
}

impl MemorySource {
    /// An empty source.
    #[must_use]
    pub fn new() -> Self {
        MemorySource::default()
    }

    /// A source that only has profile files, as used before package build.
    pub fn with_deferred_references(mut self) -> Self {
        self.defer_references = true;
        self
    }

    /// Adds or replaces an asset. The ID is not checked here; the loader checks every ID it lists.
    pub fn insert(&mut self, id: impl Into<String>, bytes: impl Into<Vec<u8>>) -> &mut Self {
        self.assets.insert(id.into(), bytes.into());
        self
    }

    /// Adds an asset (builder style).
    #[must_use]
    pub fn with(mut self, id: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        self.insert(id, bytes);
        self
    }

    /// Removes an asset.
    pub fn remove(&mut self, id: &str) -> Option<Vec<u8>> {
        self.assets.remove(id)
    }
}

impl ProfileSource for MemorySource {
    fn is_complete(&self) -> bool {
        !self.defer_references
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
        check_prefix(prefix)?;
        Ok(self
            .assets
            .range(prefix.to_owned()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(k, _)| k.clone())
            .collect())
    }

    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
        let bytes = self
            .assets
            .get(id)
            .ok_or_else(|| SourceError::NotFound(id.to_owned()))?;
        if bytes.len() > max_bytes {
            return Err(SourceError::TooLarge {
                id: id.to_owned(),
                len: bytes.len() as u64,
                max: max_bytes,
            });
        }
        Ok(bytes.clone())
    }
}

/// A package laid out as a folder: asset ID `profile/movement.toml` is the file
/// `<root>/profile/movement.toml`. For development and tests.
///
/// Listing follows symbolic links (to at most 16 folder levels) and refuses files whose relative path is not
/// a valid asset ID, so a folder that lists cleanly packs cleanly.
#[derive(Debug, Clone)]
pub struct FolderSource {
    root: PathBuf,
}

impl FolderSource {
    /// A source rooted at the package folder (the folder that holds `profile/`).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        FolderSource { root: root.into() }
    }

    /// The package folder.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_of(&self, id: &str) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(id.split('/'));
        p
    }

    fn walk(
        &self,
        dir: &Path,
        id_prefix: &str,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<(), SourceError> {
        let io = |e: std::io::Error| SourceError::Io {
            id: id_prefix.to_owned(),
            message: e.to_string(),
        };
        if depth > MAX_FOLDER_DEPTH {
            return Err(SourceError::Io {
                id: id_prefix.to_owned(),
                message: format!("folders nested deeper than {MAX_FOLDER_DEPTH} levels"),
            });
        }
        for item in fs::read_dir(dir).map_err(io)? {
            let item = item.map_err(io)?;
            let file_name = item.file_name();
            if cs_pack_core::folder::is_metadata(id_prefix, &file_name)
                && !item.file_type().map_err(io)?.is_dir()
            {
                continue;
            }
            let Some(name) = file_name.to_str() else {
                return Err(SourceError::InvalidAssetId(format!(
                    "{id_prefix}{}",
                    file_name.to_string_lossy()
                )));
            };
            let id = format!("{id_prefix}{name}");
            let meta = fs::metadata(item.path()).map_err(|e| SourceError::Io {
                id: id.clone(),
                message: e.to_string(),
            })?;
            if meta.is_dir() {
                let sub = format!("{id}/");
                if check_prefix(&sub).is_err() {
                    return Err(SourceError::InvalidAssetId(id));
                }
                self.walk(&item.path(), &sub, depth + 1, out)?;
            } else {
                if !is_valid_asset_id(&id) {
                    return Err(SourceError::InvalidAssetId(id));
                }
                out.push(id);
            }
        }
        Ok(())
    }
}

impl ProfileSource for FolderSource {
    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
        check_prefix(prefix)?;
        let dir = if prefix.is_empty() {
            self.root.clone()
        } else {
            self.path_of(prefix.trim_end_matches('/'))
        };
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        self.walk(&dir, prefix, 0, &mut out)?;
        out.sort();
        Ok(out)
    }

    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
        if !is_valid_asset_id(id) {
            return Err(SourceError::InvalidAssetId(id.to_owned()));
        }
        let (prefix, name) = id.rsplit_once('/').unwrap_or(("", id));
        if cs_pack_core::folder::is_metadata(prefix, name.as_ref()) {
            return Err(SourceError::NotFound(id.to_owned()));
        }
        let path = self.path_of(id);
        let io = |e: std::io::Error| {
            if e.kind() == std::io::ErrorKind::NotFound {
                SourceError::NotFound(id.to_owned())
            } else {
                SourceError::Io {
                    id: id.to_owned(),
                    message: e.to_string(),
                }
            }
        };
        let file = fs::File::open(&path).map_err(io)?;
        let meta = file.metadata().map_err(io)?;
        if !meta.is_file() {
            return Err(SourceError::NotFound(id.to_owned()));
        }
        let too_large = |len: u64| SourceError::TooLarge {
            id: id.to_owned(),
            len,
            max: max_bytes,
        };
        if meta.len() > max_bytes as u64 {
            return Err(too_large(meta.len()));
        }
        // Read at most one byte past the limit, in case the file grew since `metadata`.
        let mut bytes = Vec::new();
        file.take(max_bytes as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() > max_bytes {
            return Err(too_large(bytes.len() as u64));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_lists_by_prefix() {
        let s = MemorySource::new()
            .with("profile/a.toml", "x")
            .with("profile/tables/t.schema.toml", "y")
            .with("profilex/b", "z")
            .with("tables/t", "w");
        assert_eq!(
            s.list("profile/").unwrap(),
            ["profile/a.toml", "profile/tables/t.schema.toml"]
        );
        assert_eq!(s.list("").unwrap().len(), 4);
        assert!(s.list("profile").is_err());
        assert!(s.list("/").is_err());
        assert!(matches!(
            s.read("profile/a.toml", 0),
            Err(SourceError::TooLarge { .. })
        ));
        assert!(matches!(s.read("nope", 10), Err(SourceError::NotFound(_))));
    }

    #[test]
    fn folder_lists_and_reads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("profile/tables")).unwrap();
        fs::write(root.join("profile/profile.toml"), "x").unwrap();
        fs::write(root.join("profile/tables/t.schema.toml"), "y").unwrap();
        let s = FolderSource::new(root);
        assert_eq!(
            s.list("profile/").unwrap(),
            ["profile/profile.toml", "profile/tables/t.schema.toml"]
        );
        assert_eq!(s.list("nothing/").unwrap(), Vec::<String>::new());
        assert_eq!(s.read("profile/profile.toml", 10).unwrap(), b"x");
        assert!(matches!(
            s.read("profile/profile.toml", 0),
            Err(SourceError::TooLarge { .. })
        ));
        assert!(matches!(
            s.read("profile/nope.toml", 10),
            Err(SourceError::NotFound(_))
        ));
        assert!(matches!(
            s.read("../etc/passwd", 10),
            Err(SourceError::InvalidAssetId(_))
        ));
        assert!(matches!(
            s.read("profile/tables", 10),
            Err(SourceError::NotFound(_) | SourceError::Io { .. })
        ));
        fs::write(root.join("profile/Bad.toml"), "z").unwrap();
        assert!(
            matches!(s.list("profile/"), Err(SourceError::InvalidAssetId(id)) if id == "profile/Bad.toml")
        );
    }
}
