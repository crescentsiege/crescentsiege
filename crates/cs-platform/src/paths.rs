//! OS, portable and per-realm folder discovery (PLAT-003, PLAT-030, PLAT-031).

use std::io;
use std::path::{Path, PathBuf};
use std::{env, fs};

use directories::{BaseDirs, UserDirs};
use thiserror::Error;

use crate::fs::validate_utf8_path;

/// Folder conventions supported by the engine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Platform {
    Windows,
    Linux,
    MacOs,
}

impl Platform {
    fn current() -> io::Result<Self> {
        match env::consts::OS {
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            "macos" => Ok(Self::MacOs),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no Crescent Siege folder conventions for this OS",
            )),
        }
    }
}

/// OS folder roots before adding any Crescent Siege components.
#[derive(Clone, Debug)]
pub struct BaseFolders {
    /// Roaming AppData, XDG config home or Library/Application Support.
    pub config: PathBuf,
    /// Local AppData, XDG cache home or Library/Caches.
    pub cache: PathBuf,
    /// Local AppData, XDG state home or Library/Logs.
    pub state: PathBuf,
    /// The user's Pictures folder.
    pub pictures: PathBuf,
}

impl BaseFolders {
    fn discover(platform: Platform) -> io::Result<Self> {
        let base = BaseDirs::new()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "could not discover OS folder roots"))?;
        let state = match platform {
            Platform::Windows => base.data_local_dir().to_owned(),
            Platform::Linux => base
                .state_dir()
                .map_or_else(|| base.home_dir().join(".local/state"), Path::to_owned),
            Platform::MacOs => base.home_dir().join("Library/Logs"),
        };
        let pictures = (platform == Platform::Linux)
            .then(|| env::var_os("XDG_PICTURES_DIR"))
            .flatten()
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| UserDirs::new()?.picture_dir().map(Path::to_owned))
            .unwrap_or_else(|| base.home_dir().join("Pictures"));
        Ok(Self {
            config: base.config_dir().to_owned(),
            cache: base.cache_dir().to_owned(),
            state,
            pictures,
        })
    }
}

/// The program's UTF-8 folder paths. Discovery does not create directories.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Paths {
    settings: PathBuf,
    cache: PathBuf,
    logs: PathBuf,
    screenshots: PathBuf,
    portable: bool,
}

impl Paths {
    /// Uses the running executable and the current OS's user folder conventions.
    pub fn discover() -> io::Result<Self> {
        let platform = Platform::current()?;
        Self::resolve(&env::current_exe()?, platform, || BaseFolders::discover(platform))
    }

    /// Resolves paths for an injected executable and OS. The base-folder
    /// provider is called only when portable mode is inactive.
    pub fn resolve(
        executable: &Path,
        platform: Platform,
        base: impl FnOnce() -> io::Result<BaseFolders>,
    ) -> io::Result<Self> {
        let install = executable
            .parent()
            .filter(|parent| {
                executable.is_absolute() && executable.file_name().is_some() && !parent.as_os_str().is_empty()
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected an absolute executable path",
                )
            })?;
        validate_utf8_path(executable)?;
        let portable = match fs::metadata(install.join("portable.toml")) {
            Ok(metadata) => metadata.is_file(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };

        let (settings, cache, logs, screenshots) = if portable {
            (
                install.join("settings"),
                install.join("cache"),
                install.join("logs"),
                install.join("screenshots"),
            )
        } else {
            let BaseFolders {
                config,
                cache,
                state,
                pictures,
            } = base()?;
            let app = if platform == Platform::Linux {
                "crescentsiege"
            } else {
                "CrescentSiege"
            };
            let cache = if platform == Platform::Windows {
                cache.join(app).join("cache")
            } else {
                cache.join(app)
            };
            let logs = if platform == Platform::MacOs {
                state.join(app)
            } else {
                state.join(app).join("logs")
            };
            (config.join(app), cache, logs, pictures.join("Crescent Siege"))
        };
        for folder in [&settings, &cache, &logs, &screenshots] {
            validate_utf8_path(folder)?;
            if !folder.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected absolute OS folder roots",
                ));
            }
        }
        Ok(Self {
            settings,
            cache,
            logs,
            screenshots,
            portable,
        })
    }

    pub fn settings(&self) -> &Path {
        &self.settings
    }

    pub fn cache(&self) -> &Path {
        &self.cache
    }

    /// Shared directory for program logs and crash reports.
    pub fn logs(&self) -> &Path {
        &self.logs
    }

    pub fn screenshots(&self) -> &Path {
        &self.screenshots
    }

    pub fn is_portable(&self) -> bool {
        self.portable
    }

    /// Realm-local settings, credentials and content cache (PKG-070).
    pub fn for_realm(&self, id: &RealmId) -> io::Result<RealmPaths> {
        Ok(RealmPaths {
            settings: realm_folder(&self.settings, id)?,
            cache: realm_folder(&self.cache, id)?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RealmPaths {
    settings: PathBuf,
    cache: PathBuf,
}

impl RealmPaths {
    /// Root for this realm's settings and saved credentials.
    pub fn settings(&self) -> &Path {
        &self.settings
    }

    /// Root for this realm's blob store, manifests and current-release marker.
    pub fn cache(&self) -> &Path {
        &self.cache
    }
}

/// A PKG-001 realm ID.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RealmId(String);

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("realm ID must contain 3 to 40 lowercase ASCII letters, digits or hyphens")]
pub struct InvalidRealmId;

impl RealmId {
    pub fn new(id: impl Into<String>) -> Result<Self, InvalidRealmId> {
        let id = id.into();
        if (3..=40).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        {
            return Ok(Self(id));
        }
        Err(InvalidRealmId)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn realm_folder(base: &Path, id: &RealmId) -> io::Result<PathBuf> {
    #[cfg(windows)]
    if crate::fs::is_reserved_windows_name(id.as_str()) {
        // Use a verbatim path so a grammar-valid realm ID such as "con" is
        // interpreted by the filesystem as a directory component.
        let base = std::path::absolute(base)?;
        let base = validate_utf8_path(&base)?;
        let verbatim = if base.starts_with(r"\\?\") {
            PathBuf::from(base)
        } else if let Some(unc) = base.strip_prefix(r"\\") {
            PathBuf::from(format!(r"\\?\UNC\{unc}"))
        } else {
            PathBuf::from(format!(r"\\?\{base}"))
        };
        return Ok(verbatim.join(id.as_str()));
    }
    // Keep the same API on all targets, including Windows's fallible conversion.
    validate_utf8_path(base)?;
    Ok(base.join(id.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(root: &Path) -> BaseFolders {
        BaseFolders {
            config: root.join("config"),
            cache: root.join("cache"),
            state: root.join("state"),
            pictures: root.join("pictures"),
        }
    }

    #[test] // PLAT-003: without the portable marker nothing lives in the installation folder.
    fn plat_003_folders_stay_outside_the_installation_unless_portable() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("install");
        fs::create_dir(&install).unwrap();
        let executable = install.join("cs-client");
        for platform in [Platform::Windows, Platform::Linux, Platform::MacOs] {
            let paths = Paths::resolve(&executable, platform, || Ok(base(root.path()))).unwrap();
            assert!(!paths.is_portable());
            for folder in [paths.settings(), paths.cache(), paths.logs(), paths.screenshots()] {
                assert!(!folder.starts_with(&install), "{folder:?}");
            }
        }

        fs::write(install.join("portable.toml"), b"").unwrap();
        let paths = Paths::resolve(&executable, Platform::Linux, || {
            panic!("portable mode must not consult the OS folders")
        })
        .unwrap();
        assert!(paths.is_portable());
        for folder in [paths.settings(), paths.cache(), paths.logs(), paths.screenshots()] {
            assert_eq!(folder.parent(), Some(install.as_path()));
        }
        // Resolving creates nothing, inside or outside the installation.
        assert_eq!(fs::read_dir(&install).unwrap().count(), 1);
        assert!(!root.path().join("config").exists());
    }

    #[test] // PLAT-030: each OS's conventional roots, with the program's own folder name.
    fn plat_030_os_folder_conventions() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("bin").join("cs-client");
        let roots = base(root.path());
        let resolve = |platform| Paths::resolve(&executable, platform, || Ok(roots.clone())).unwrap();

        let windows = resolve(Platform::Windows);
        assert_eq!(windows.settings(), roots.config.join("CrescentSiege"));
        assert_eq!(windows.cache(), roots.cache.join("CrescentSiege").join("cache"));
        assert_eq!(windows.logs(), roots.state.join("CrescentSiege").join("logs"));

        let linux = resolve(Platform::Linux);
        assert_eq!(linux.settings(), roots.config.join("crescentsiege"));
        assert_eq!(linux.cache(), roots.cache.join("crescentsiege"));
        assert_eq!(linux.logs(), roots.state.join("crescentsiege").join("logs"));

        let macos = resolve(Platform::MacOs);
        assert_eq!(macos.settings(), roots.config.join("CrescentSiege"));
        assert_eq!(macos.cache(), roots.cache.join("CrescentSiege"));
        assert_eq!(macos.logs(), roots.state.join("CrescentSiege"));
        for paths in [windows, linux, macos] {
            assert_eq!(paths.screenshots(), roots.pictures.join("Crescent Siege"));
        }

        assert!(Paths::resolve(Path::new("cs-client"), Platform::Linux, || Ok(roots.clone())).is_err());
        let relative = BaseFolders {
            config: PathBuf::from("config"),
            ..roots.clone()
        };
        assert!(Paths::resolve(&executable, Platform::Linux, || Ok(relative)).is_err());
    }

    #[test] // PLAT-031: every realm gets its own settings and cache folder, named by its ID.
    fn plat_031_realms_have_separate_settings_and_cache_folders() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("bin").join("cs-client");
        let paths = Paths::resolve(&executable, Platform::Linux, || Ok(base(root.path()))).unwrap();
        let first = paths.for_realm(&RealmId::new("first-realm").unwrap()).unwrap();
        let second = paths.for_realm(&RealmId::new("second-realm").unwrap()).unwrap();
        assert_eq!(first.settings(), paths.settings().join("first-realm"));
        assert_eq!(first.cache(), paths.cache().join("first-realm"));
        assert_eq!(second.settings(), paths.settings().join("second-realm"));
        assert_eq!(second.cache(), paths.cache().join("second-realm"));
        for one in [first.settings(), first.cache()] {
            for other in [second.settings(), second.cache()] {
                assert!(!one.starts_with(other) && !other.starts_with(one));
            }
        }
        for invalid in ["ab", "Upper-case", "dot.realm", "a/b", &"x".repeat(41)] {
            assert!(RealmId::new(invalid).is_err(), "accepted {invalid:?}");
        }
    }
}
