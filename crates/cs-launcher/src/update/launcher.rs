//! LCH-024 and PKG-061 signed launcher self-update.

use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use cs_pack_core::{AssetKind, Channel, KeyId, MAX_REALM_FILE_BYTES, Role, TrustedKey};
use cs_platform::paths::Platform;
use semver::Version;
use serde::Deserialize;
use url::Url;

use crate::cache::RealmCache;
use crate::http;
use crate::instance::REPLACEMENT_ENV;
use crate::realms::Launcher;

use super::build::{below, host_cache, platform};
use super::download::Downloads;
use super::frame::verify_frame;
use super::release::{Packages, SignedRelease};
use super::{UpdateControl, UpdateError, remove_dir_if_exists, remove_file_if_exists};

#[derive(Debug)]
pub struct BuildHost {
    url: Url,
    keys: Vec<TrustedKey>,
}

impl BuildHost {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn new(url: Url, keys: Vec<TrustedKey>) -> Result<Self, UpdateError> {
        // Like client-build downloads, allow HTTP only on loopback.
        http::validate(&url, false).map_err(io::Error::other)?;
        if url.query().is_some() || url.fragment().is_some() || keys.is_empty() {
            return Err(UpdateError::Invalid(
                "invalid launcher build host or empty build keys",
            ));
        }
        let mut ids = HashSet::new();
        if !keys.iter().all(|key| ids.insert(key.id())) {
            return Err(UpdateError::Invalid("duplicate launcher build key"));
        }
        Ok(Self { url, keys })
    }

    pub fn compiled() -> Result<Option<Self>, UpdateError> {
        match (option_env!("CS_BUILD_URL"), option_env!("CS_BUILD_KEYS")) {
            (None, None) => Ok(None),
            (Some(url), Some(keys)) => {
                let url = Url::parse(url).map_err(io::Error::other)?;
                if url.scheme() != "https" {
                    return Err(UpdateError::Invalid("launcher build host must use HTTPS"));
                }
                Self::new(url, parse_build_keys(keys.as_bytes())?).map(Some)
            }
            _ => Err(UpdateError::Invalid(
                "CS_BUILD_URL and CS_BUILD_KEYS must be set together",
            )),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildKey {
    id: KeyId,
    key: String,
}

pub(super) fn parse_build_keys(bytes: &[u8]) -> Result<Vec<TrustedKey>, UpdateError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Keys {
        keys: Vec<BuildKey>,
    }
    if bytes.len() > MAX_REALM_FILE_BYTES {
        return Err(UpdateError::Invalid("launcher build keys exceed 64 KiB"));
    }
    let keys = str::from_utf8(bytes).map_err(io::Error::other)?;
    let keys: Keys = toml::from_str(&format!("keys = {keys}")).map_err(io::Error::other)?;
    keys.keys
        .into_iter()
        .map(|entry| {
            let bytes = STANDARD.decode(entry.key).map_err(io::Error::other)?;
            let key = TrustedKey::from_bytes(
                bytes
                    .try_into()
                    .map_err(|_| UpdateError::Invalid("invalid launcher build key length"))?,
            )?;
            if key.id() != &entry.id {
                return Err(UpdateError::Invalid(
                    "launcher build key ID does not match its public key",
                ));
            }
            Ok(key)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Windows,
    LinuxBinary,
    AppImage,
    MacBundle,
}

impl Form {
    fn asset(self) -> &'static str {
        match self {
            Self::Windows => "cs-launcher.exe",
            Self::LinuxBinary => "cs-launcher",
            Self::AppImage => "cs-launcher.appimage",
            Self::MacBundle => "cs-launcher.app.zip",
        }
    }
}

#[derive(Debug)]
pub struct Installation {
    target: PathBuf,
    executable: PathBuf,
    form: Form,
    restart: Restart,
}

type RestartFn = dyn Fn(&mut Command) -> io::Result<()> + Send + Sync;

/// Starts the replacement launcher (LCH-024). Production spawns the command;
/// tests record it instead (TST-007).
#[derive(Clone)]
struct Restart(Arc<RestartFn>);

impl Default for Restart {
    fn default() -> Self {
        Self(Arc::new(|command: &mut Command| {
            crate::spawn::spawn(command).map(drop)
        }))
    }
}

impl fmt::Debug for Restart {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Restart")
    }
}

fn appimage_path() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        env::var_os("APPIMAGE")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    } else {
        None
    }
}

pub(crate) fn portable_outer_path() -> Option<(PathBuf, Platform)> {
    match env::consts::OS {
        "linux" => appimage_path().map(|path| (path, Platform::Linux)),
        "macos" => Installation::discover()
            .ok()
            .map(|install| (install.target, Platform::MacOs)),
        _ => None,
    }
}

impl Installation {
    pub fn discover() -> io::Result<Self> {
        Self::resolve(&env::current_exe()?, appimage_path().as_deref())
    }

    /// An AppImage executes from a mount. Its outer file is the update target
    /// and the program that must be started after replacement.
    pub fn resolve(executable: &Path, appimage: Option<&Path>) -> io::Result<Self> {
        let executable = std::path::absolute(executable)?;
        let (target, executable, form) = match env::consts::OS {
            "linux" => match appimage {
                Some(image) => {
                    let image = std::path::absolute(image)?;
                    (image.clone(), image, Form::AppImage)
                }
                None => (executable.clone(), executable, Form::LinuxBinary),
            },
            "windows" => (executable.clone(), executable, Form::Windows),
            "macos" => {
                let target = executable
                    .ancestors()
                    .find(|path| path.extension().is_some_and(|ext| ext == "app"))
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::Unsupported, "launcher is outside an app bundle")
                    })?
                    .to_owned();
                (target, executable, Form::MacBundle)
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "unsupported launcher platform",
                ));
            }
        };
        if target.file_name().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a launcher file or bundle",
            ));
        }
        Ok(Self {
            target,
            executable,
            form,
            restart: Restart::default(),
        })
    }

    /// Replace how the swapped-in launcher is started. The command already
    /// holds the program, the arguments and the replacement marker.
    #[must_use]
    pub fn with_restart(
        mut self,
        restart: impl Fn(&mut Command) -> io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.restart = Restart(Arc::new(restart));
        self
    }

    /// The program a restart starts: the AppImage itself rather than its mount
    /// (LCH-010's `Exec`, LCH-024).
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    fn sibling(&self, suffix: &str) -> io::Result<PathBuf> {
        let name = self
            .target
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid launcher installation"))?;
        let mut name = name.to_os_string();
        name.push(suffix);
        Ok(self.target.with_file_name(name))
    }

    /// Called by the replacement after it acquires the primary lock. Windows
    /// can briefly retain an image mapping while the predecessor exits.
    pub fn cleanup_old(&self) -> io::Result<()> {
        let old = self.sibling(".old")?;
        match self.form {
            Form::Windows => {
                for _ in 0..20 {
                    match remove_file_if_exists(&old) {
                        Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        result => return result,
                    }
                }
                remove_file_if_exists(&old)
            }
            Form::MacBundle => remove_dir_if_exists(&old),
            _ => Ok(()),
        }
    }

    fn stage(&self, payload: &Path, staging: &Path) -> io::Result<PathBuf> {
        if self.form == Form::MacBundle {
            let unpacked = staging.join("unpacked");
            fs::create_dir(&unpacked)?;
            // The macOS archive includes the bundle's symlinks and Apple
            // metadata. The system extractor restores both from a ditto ZIP.
            let status = Command::new("/usr/bin/ditto")
                .args(["-x", "-k", "--rsrc"])
                .arg(payload)
                .arg(&unpacked)
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "could not unpack launcher bundle ({status})"
                )));
            }
            let mut bundles = fs::read_dir(unpacked)?.filter_map(|entry| match entry {
                Ok(entry) if Path::new(&entry.file_name()).extension() == Some(OsStr::new("app")) => {
                    Some(Ok(entry))
                }
                Ok(_) => None,
                Err(error) => Some(Err(error)),
            });
            let bundle = bundles
                .next()
                .transpose()?
                .ok_or_else(|| io::Error::other("archive has no launcher bundle"))?;
            let relative_executable = self
                .executable
                .strip_prefix(&self.target)
                .map_err(io::Error::other)?;
            if bundles.next().transpose()?.is_some()
                || !bundle.file_type()?.is_dir()
                || !bundle.path().join(relative_executable).is_file()
            {
                return Err(io::Error::other("archive has an invalid launcher bundle"));
            }
            return Ok(bundle.path());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(payload, fs::Permissions::from_mode(0o755))?;
        }
        Ok(payload.to_owned())
    }

    fn swap_and_restart(&self, staged: &Path, staging: &Path, args: &[OsString]) -> io::Result<()> {
        let new = self.sibling(".new")?;
        let rename_old = matches!(self.form, Form::Windows | Form::MacBundle);
        let old = if rename_old {
            self.sibling(".old")?
        } else {
            staging.join("previous")
        };
        self.remove_staged(&new)?;

        if rename_old {
            self.cleanup_old()?;
        } else if fs::hard_link(&self.target, &old).is_err() {
            fs::copy(&self.target, &old)?;
        }
        fs::rename(staged, &new)?;
        if rename_old && let Err(error) = fs::rename(&self.target, &old) {
            let _ = self.remove_staged(&new);
            return Err(error);
        }
        if let Err(error) = fs::rename(&new, &self.target) {
            let _ = self.remove_staged(&new);
            if rename_old {
                self.restore(&old, &error)?;
            }
            return Err(error);
        }
        let mut command = Command::new(&self.executable);
        command.args(args).env(REPLACEMENT_ENV, "1");
        if self.form == Form::AppImage {
            for variable in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
                command.env_remove(variable);
            }
        }
        if let Err(error) = (self.restart.0)(&mut command) {
            if self.form == Form::MacBundle {
                fs::rename(&self.target, &new)?;
            }
            self.restore(&old, &error)?;
            let _ = self.remove_staged(&new);
            return Err(error);
        }
        Ok(())
    }

    fn restore(&self, old: &Path, failure: &io::Error) -> io::Result<()> {
        fs::rename(old, &self.target).map_err(|error| {
            io::Error::other(format!("{failure}; could not restore previous launcher: {error}"))
        })
    }

    fn remove_staged(&self, path: &Path) -> io::Result<()> {
        if self.form == Form::MacBundle {
            remove_dir_if_exists(path)
        } else {
            remove_file_if_exists(path)
        }
    }
}

#[derive(Debug)]
pub enum SelfUpdate {
    Current,
    Restarted(Version),
    InstallManually { version: Version, error: io::Error },
}

impl Launcher<'_> {
    /// Run once at primary startup, before handling initial or queued requests.
    /// After Restarted, exit and release the primary lock for the replacement.
    pub fn check_self_update(
        &self,
        host: Option<&BuildHost>,
        installation: &Installation,
        current: &Version,
        args: &[OsString],
    ) -> Result<SelfUpdate, UpdateError> {
        let Some(host) = host else {
            return Ok(SelfUpdate::Current);
        };
        if self.has_running_clients() {
            return Err(UpdateError::Invalid("self-update must precede starting clients"));
        }
        let (platform, _) = platform().ok_or(UpdateError::Invalid("unsupported launcher build platform"))?;
        let name = format!("launcher.{platform}");
        let settings = self.settings();
        let downloads = Downloads {
            control: UpdateControl::new(self.update_io.clock.clone()),
            settings: settings.clone(),
            limits: settings.limits,
            allow_insecure: false,
            http: self.update_io.transport.clone(),
        };
        let realm = "builds"
            .parse()
            .map_err(|_| UpdateError::Invalid("invalid build realm ID"))?;
        let release =
            match SignedRelease::fetch(&downloads, &host.url, &realm, &Channel::default(), &host.keys) {
                Ok(release) => release,
                Err(error) if error.unreachable() => {
                    tracing::warn!(%error, "launcher build host is unreachable");
                    return Ok(SelfUpdate::Current);
                }
                Err(error) => return Err(error),
            };
        let mut matching = release
            .manifest
            .packages()
            .iter()
            .filter(|package| package.name.as_str() == name);
        let Some(package) = matching.next() else {
            return Ok(SelfUpdate::Current);
        };
        if matching.next().is_some() {
            return Err(UpdateError::Invalid(
                "release has multiple launcher packages for this platform",
            ));
        }
        if !below(current, &package.version) {
            return Ok(SelfUpdate::Current);
        }

        let version = package.version.clone();
        let paths = self.files().platform();
        if installation.form == Form::MacBundle
            && paths.is_portable()
            && paths.settings().starts_with(&installation.target)
        {
            return Ok(SelfUpdate::InstallManually {
                version,
                error: io::Error::other("portable data is inside the bundle being replaced"),
            });
        }
        let parent = installation
            .target
            .parent()
            .ok_or(UpdateError::Invalid("invalid launcher installation"))?;
        let staging = match tempfile::tempdir_in(parent) {
            Ok(staging) => staging,
            Err(error) if read_only(&error) => return Ok(SelfUpdate::InstallManually { version, error }),
            Err(error) => return Err(error.into()),
        };
        let cache = RealmCache::new(host_cache(&self.files().builds(), &host.url)?.join(name));
        release.check_history(&cache, false)?;
        let packages = Packages::load(
            std::slice::from_ref(package),
            &cache,
            downloads.limits,
            Some((&downloads, &host.url, true)),
        )?;
        let manifest = packages
            .manifests
            .first()
            .ok_or(UpdateError::Invalid("missing launcher package manifest"))?;
        if manifest
            .assets()
            .iter()
            .any(|entry| entry.kind != AssetKind::Raw || entry.role != Role::Client)
        {
            return Err(UpdateError::Invalid(
                "launcher package contains a non-client or non-raw asset",
            ));
        }
        let entry = manifest
            .assets()
            .iter()
            .find(|entry| entry.id.as_str() == installation.form.asset())
            .ok_or(UpdateError::Invalid(
                "launcher package is missing its distribution file",
            ))?;
        downloads.asset(&cache, &host.url, entry)?;

        let payload = staging.path().join("payload");
        let install = || -> io::Result<()> {
            let mut file = File::create_new(&payload)?;
            verify_frame(
                &cache.blob(entry.hash),
                entry.hash,
                Some((entry.size, entry.stored_size)),
                downloads.limits.max_asset_size,
                &mut file,
            )?;
            file.sync_all()?;
            drop(file);
            let staged = installation.stage(&payload, staging.path())?;
            installation.swap_and_restart(&staged, staging.path(), args)
        };
        release.write(&cache)?;
        release.accept(&cache)?;
        if let Err(error) = install() {
            return if read_only(&error) {
                Ok(SelfUpdate::InstallManually { version, error })
            } else {
                Err(error.into())
            };
        }
        Ok(SelfUpdate::Restarted(version))
    }
}

fn read_only(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_key_configuration_is_bounded_and_checks_key_ids() {
        let secret = cs_pack_core::SecretKey::generate().unwrap();
        let public = secret.public_key();
        let encoded = STANDARD.encode(public.as_bytes());
        let keys = format!(r#"[{{ id = "{}", key = "{encoded}" }}]"#, public.id());
        assert_eq!(parse_build_keys(keys.as_bytes()).unwrap(), [public]);
        assert!(parse_build_keys(keys.as_bytes().split_last().unwrap().1).is_err());
        assert!(parse_build_keys(&vec![b' '; MAX_REALM_FILE_BYTES + 1]).is_err());
        let different = cs_pack_core::SecretKey::generate().unwrap().public_key();
        let keys = format!(r#"[{{ id = "{}", key = "{encoded}" }}]"#, different.id());
        assert!(parse_build_keys(keys.as_bytes()).is_err());
    }
}
