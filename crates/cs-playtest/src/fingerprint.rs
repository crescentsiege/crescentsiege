//! The pack cache key: a SHA-256 over everything that shapes the packed assets.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::Command;

use ring::digest::{Context, SHA256};

use crate::Error;

const LFS_POINTER: &[u8] = b"version https://git-lfs.github.com/spec/v1";

/// The cache key and the package's `name@version`.
#[derive(Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub key: String,
    pub package: String,
}

pub fn fingerprint(checkout: &Path, engine: &Path) -> Result<Fingerprint, Error> {
    let mut hasher = Hasher {
        digest: Context::new(&SHA256),
        checkout: checkout.to_owned(),
    };
    // A checkout without Git (an unpacked archive) is keyed by its files alone.
    hasher.update(&git(checkout, ["rev-parse", "HEAD"]).unwrap_or_default());
    hasher.update(&git(engine, ["rev-parse", "HEAD"]).unwrap_or_default());
    let package = checkout.join("package");
    // Hash the package as the packer sees it, including smudged LFS files and files Git ignores.
    hasher.tree(checkout, &package, true)?;
    hasher.tree(checkout, &checkout.join("src/events"), false)?;
    hasher.file(checkout, &checkout.join("src/tables/npc_menus.toml"), false)?;
    hasher.update(b"\0engine\0");
    let dirty = git(
        engine,
        [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--",
            "crates/",
            "Cargo.toml",
            "Cargo.lock",
            ".cargo/",
        ],
    )
    .unwrap_or_default();
    let mut records: Vec<&[u8]> = dirty
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .collect();
    records.sort_unstable();
    for record in records {
        if let Some(path) = record.get(3..).and_then(|path| std::str::from_utf8(path).ok()) {
            hasher.file(engine, &engine.join(path), false)?;
        }
    }
    // The pack registry reads overrides from CS_PACK_*.
    let mut overrides: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| name.as_encoded_bytes().starts_with(b"CS_PACK_"))
        .collect();
    overrides.sort();
    for (name, value) in overrides {
        hasher.update(name.as_encoded_bytes());
        hasher.update(b"=");
        hasher.update(value.as_encoded_bytes());
        hasher.update(b"\0");
    }
    let descriptor_path = package.join("package.toml");
    let descriptor: toml::Table = fs::read_to_string(&descriptor_path)
        .map_err(|error| Error::io(&descriptor_path, error))?
        .parse()
        .map_err(|error| Error::msg(format!("{}: {error}", descriptor_path.display())))?;
    let field = |name: &str| {
        descriptor
            .get(name)
            .and_then(toml::Value::as_str)
            .ok_or_else(|| Error::msg(format!("{}: missing {name}", descriptor_path.display())))
    };
    let package = format!("{}@{}", field("name")?, field("version")?);
    let key = hasher
        .digest
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Fingerprint { key, package })
}

fn git<const N: usize>(dir: &Path, args: [&str; N]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

struct Hasher {
    digest: Context,
    checkout: PathBuf,
}

impl Hasher {
    fn update(&mut self, bytes: &[u8]) {
        self.digest.update(bytes);
    }

    /// One entry: its path relative to `root` with `/` separators, its kind and its contents.
    fn file(&mut self, root: &Path, path: &Path, check_lfs: bool) -> Result<(), Error> {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let name: Vec<_> = relative.components().map(|part| part.as_os_str()).collect();
        let name = name.join(OsStr::new("/"));
        self.update(name.as_encoded_bytes());
        self.update(b"\0");
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.update(b"missing\0");
                return Ok(());
            }
            Err(error) => return Err(Error::io(path, error)),
        };
        if metadata.is_symlink() {
            let target = fs::read_link(path).map_err(|error| Error::io(path, error))?;
            self.update(b"link\0");
            self.update(target.as_os_str().as_encoded_bytes());
            self.update(b"\0");
        } else if metadata.is_file() {
            let mut file = fs::File::open(path).map_err(|error| Error::io(path, error))?;
            let mut contents = Context::new(&SHA256);
            let mut buffer = vec![0; 1 << 16];
            let mut first = true;
            loop {
                let read = file.read(&mut buffer).map_err(|error| Error::io(path, error))?;
                let Some(chunk) = buffer.get(..read) else { break };
                if read == 0 {
                    break;
                }
                if first && check_lfs && metadata.len() < 1024 && chunk.starts_with(LFS_POINTER) {
                    return Err(Error::msg(format!(
                        "Git LFS pointer at {}\nRun in {}: git lfs install --local; git lfs pull",
                        relative.display(),
                        self.checkout.display()
                    )));
                }
                first = false;
                contents.update(chunk);
            }
            self.update(b"file\0");
            self.update(contents.finish().as_ref());
        } else {
            self.update(b"other\0");
        }
        Ok(())
    }

    /// A folder and everything below it in name order, without following symbolic links.
    fn tree(&mut self, root: &Path, folder: &Path, check_lfs: bool) -> Result<(), Error> {
        self.file(root, folder, check_lfs)?;
        if !fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.is_dir()) {
            return Ok(());
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(folder)
            .map_err(|error| Error::io(folder, error))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<_, _>>()
            .map_err(|error| Error::io(folder, error))?;
        entries.sort();
        for path in entries {
            self.tree(root, &path, check_lfs)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkout() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("package");
        fs::create_dir_all(package.join("tables")).unwrap();
        fs::write(
            package.join("package.toml"),
            "name = \"demo\"\nversion = \"1.2.3\"\n",
        )
        .unwrap();
        fs::write(package.join("tables/a.toml"), "x = 1\n").unwrap();
        dir
    }

    #[test]
    fn tst_046_cache_key_follows_package_contents_and_refuses_lfs_pointers() {
        let dir = checkout();
        let engine = tempfile::tempdir().unwrap();
        let first = fingerprint(dir.path(), engine.path()).unwrap();
        assert_eq!(first.package, "demo@1.2.3");
        assert_eq!(first.key.len(), 64);
        assert_eq!(fingerprint(dir.path(), engine.path()).unwrap(), first);

        fs::write(dir.path().join("package/tables/a.toml"), "x = 2\n").unwrap();
        let changed = fingerprint(dir.path(), engine.path()).unwrap();
        assert_ne!(changed.key, first.key);
        // A file outside the hashed inputs does not change the key.
        fs::write(dir.path().join("notes.txt"), "unrelated").unwrap();
        assert_eq!(fingerprint(dir.path(), engine.path()).unwrap(), changed);

        fs::write(
            dir.path().join("package/tables/b.bin"),
            "version https://git-lfs.github.com/spec/v1\noid sha256:00\nsize 9\n",
        )
        .unwrap();
        let error = fingerprint(dir.path(), engine.path()).unwrap_err().to_string();
        assert!(error.contains("Git LFS pointer"), "{error}");
        assert!(error.contains("git lfs pull"), "{error}");
    }

    #[test]
    fn tst_046_cache_key_follows_link_targets_and_needs_a_named_package() {
        let dir = checkout();
        let engine = tempfile::tempdir().unwrap();
        let first = fingerprint(dir.path(), engine.path()).unwrap();
        // The draft events and the unpublished menu table shape the staged package, so they count.
        fs::create_dir_all(dir.path().join("src/tables")).unwrap();
        fs::write(dir.path().join("src/tables/npc_menus.toml"), "[[row]]\nid = 1\n").unwrap();
        let with_menus = fingerprint(dir.path(), engine.path()).unwrap();
        assert_ne!(with_menus.key, first.key);
        #[cfg(unix)]
        {
            let link = dir.path().join("package/tables/link.toml");
            std::os::unix::fs::symlink("a.toml", &link).unwrap();
            let linked = fingerprint(dir.path(), engine.path()).unwrap();
            assert_ne!(linked.key, with_menus.key);
            // A link is hashed by its target name, not followed.
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink("b.toml", &link).unwrap();
            assert_ne!(fingerprint(dir.path(), engine.path()).unwrap().key, linked.key);
        }

        fs::write(dir.path().join("package/package.toml"), "name = \"demo\"\n").unwrap();
        let error = fingerprint(dir.path(), engine.path()).unwrap_err().to_string();
        assert!(error.ends_with("missing version"), "{error}");
        fs::write(dir.path().join("package/package.toml"), "name = [").unwrap();
        let error = fingerprint(dir.path(), engine.path()).unwrap_err().to_string();
        assert!(error.contains("package.toml"), "{error}");
        fs::remove_file(dir.path().join("package/package.toml")).unwrap();
        assert!(fingerprint(dir.path(), engine.path()).is_err());
    }
}
