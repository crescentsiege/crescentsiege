//! Settings command line, startup overrides and profile selection (SET-027, SET-038).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use cs_engine::assets::load_item_profile;
use cs_formats::strings::language_key;
use cs_pack_core::Realm;
use cs_platform::paths::{Paths, RealmId, RealmPaths};
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::settings_schema::{self, Schema, Scope};
use cs_profile::{Profile, ProfileSource, SourceError};
use toml::Value;

use crate::{
    capture::Content,
    front::{
        StartupChecks,
        roles::{ContentError, FrontContent},
    },
    startup::{self, LaunchToken},
};

use super::display::{Display, DisplayNotice, DisplayPlatform};
use super::files;
use super::store::{RuntimeLimits, SettingsStore};

const MAX_FLAGS: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct SettingFlags(Vec<(String, Value)>);

#[derive(Debug, thiserror::Error)]
pub enum FlagError {
    #[error("--setting needs a UTF-8 key=TOML-value")]
    Syntax,
    #[error("expected at most 64 --setting flags")]
    TooMany,
    #[error("unknown setting {0}")]
    Unknown(String),
    #[error("remembered setting {0} cannot be set by a flag")]
    Remembered(String),
    #[error("invalid --setting value for {0}")]
    Invalid(String),
}

impl SettingFlags {
    pub fn parse<'a>(args: impl IntoIterator<Item = &'a str>) -> Result<Self, FlagError> {
        let mut flags = Vec::new();
        for (index, arg) in args.into_iter().enumerate() {
            if index >= MAX_FLAGS {
                return Err(FlagError::TooMany);
            }
            let (key, value) = arg.split_once('=').ok_or(FlagError::Syntax)?;
            if key.is_empty()
                || key.len() > 64
                || !key
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._".contains(&c))
                || value.len() > files::MAX_FILE_BYTES
            {
                return Err(FlagError::Syntax);
            }
            let value = value.parse().map_err(|_| FlagError::Invalid(key.into()))?;
            flags.push((key.to_owned(), value));
        }
        Ok(Self(flags))
    }

    /// The flags without `custom.*` keys, which only a profile defines (SET-040): what can be checked before the
    /// profile loads (ENG-130).
    fn without_custom(&self) -> Self {
        Self(
            self.0
                .iter()
                .filter(|(key, _)| !key.starts_with("custom."))
                .cloned()
                .collect(),
        )
    }

    pub(crate) fn validate(&self, schema: &Schema) -> Result<BTreeMap<String, Value>, FlagError> {
        self.0
            .iter()
            .map(|(key, value)| {
                let definition = schema.get(key).ok_or_else(|| FlagError::Unknown(key.clone()))?;
                if definition.remembered {
                    return Err(FlagError::Remembered(key.clone()));
                }
                let (value, clamped) =
                    files::normalize(&definition.ty, value).ok_or_else(|| FlagError::Invalid(key.clone()))?;
                if clamped {
                    tracing::warn!(%key, "flag clamped to the allowed setting range");
                }
                Ok((key.clone(), value))
            })
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Flag(#[from] FlagError),
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Startup(String),
    #[error("{0}")]
    Content(String),
}

impl CliError {
    pub fn code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Flag(_) | Self::Startup(_) | Self::Content(_) => 3,
        }
    }
}

#[derive(Debug, Default)]
pub struct SettingsOptions {
    flags: SettingFlags,
    realm: Option<RealmId>,
    content: Vec<PathBuf>,
    launcher_language: Option<String>,
    developer: bool,
    /// The first developer-only flag a release build was given, refused by [`Self::check_developer_mode`].
    refused_developer_flag: Option<String>,
}

impl SettingsOptions {
    /// Extracts settings-related options before the application's existing options are parsed, refusing
    /// developer-only flags in a release build (ENG-081).
    pub fn extract(args: &[OsString]) -> Result<(Self, Vec<OsString>), CliError> {
        let (options, remaining) = Self::extract_unchecked(args)?;
        options.check_developer_mode()?;
        Ok((options, remaining))
    }

    /// As [`Self::extract`], without the developer-mode check: ENG-130 runs that after logging and the crash
    /// handler, through [`Self::check_developer_mode`].
    pub fn extract_unchecked(args: &[OsString]) -> Result<(Self, Vec<OsString>), CliError> {
        let mut options = Self::default();
        let mut flags = Vec::new();
        let mut remaining = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let Some(text) = arg.to_str() else {
                remaining.push(arg.clone());
                continue;
            };
            let (name, inline) = text
                .split_once('=')
                .map_or((text, None), |(name, value)| (name, Some(value)));
            match name {
                "--dev" if inline.is_none() => options.request_developer_mode(name),
                "--setting" | "--realm" | "--lang" | "--content" => {
                    if name == "--content" {
                        options.request_developer_mode(name);
                    }
                    let value = inline
                        .map(std::ffi::OsStr::new)
                        .or_else(|| args.next().map(OsString::as_os_str));
                    let value = value.and_then(std::ffi::OsStr::to_str).filter(|v| !v.is_empty());
                    match name {
                        "--setting" => flags.push(value.ok_or(FlagError::Syntax)?),
                        "--realm" => {
                            let value =
                                value.ok_or_else(|| CliError::Usage("--realm needs a realm ID".into()))?;
                            options.realm = Some(
                                RealmId::new(value).map_err(|error| CliError::Usage(error.to_string()))?,
                            );
                        }
                        "--lang" => {
                            options.launcher_language =
                                Some(value.and_then(|tag| language_key(tag).ok()).ok_or_else(|| {
                                    CliError::Usage("--lang needs a BCP 47 language tag".into())
                                })?);
                        }
                        _ => {
                            options.content.push(value.map(PathBuf::from).ok_or_else(|| {
                                CliError::Usage("--content needs a folder or release".into())
                            })?)
                        }
                    }
                }
                _ => remaining.push(arg.clone()),
            }
        }
        options.flags = SettingFlags::parse(flags)?;
        Ok((options, remaining))
    }

    /// `flag` asks for developer mode (ENG-081): a developer build enters it, a release build refuses it at
    /// [`Self::check_developer_mode`].
    pub fn request_developer_mode(&mut self, flag: &str) {
        if cfg!(feature = "dev") {
            self.developer = true;
        } else if self.refused_developer_flag.is_none() {
            self.refused_developer_flag = Some(flag.to_owned());
        }
    }

    /// ENG-081's developer-mode check: a release build given a developer-only flag is a usage error (exit code
    /// 2) naming the first such flag.
    pub fn check_developer_mode(&self) -> Result<(), CliError> {
        match &self.refused_developer_flag {
            Some(flag) => Err(CliError::Usage(format!("{flag} requires a developer build"))),
            None => Ok(()),
        }
    }

    /// [`Self::request_developer_mode`], then [`Self::check_developer_mode`].
    pub fn enable_developer_mode(&mut self, flag: &str) -> Result<(), CliError> {
        self.request_developer_mode(flag);
        self.check_developer_mode()
    }

    pub fn is_developer(&self) -> bool {
        self.developer
    }

    /// Realm chosen at startup, if one was supplied.
    pub fn realm(&self) -> Option<&RealmId> {
        self.realm.as_ref()
    }

    /// The settings with their content loaded at once, for tools that open no window (`settings dump`).
    pub fn prepare(&self, paths: &Paths) -> Result<PreparedSettings, CliError> {
        let mut prepared = self.open_settings(paths)?;
        prepared.load_content()?;
        if let Some(error) = prepared.content_error.take() {
            return Err(CliError::Content(error));
        }
        Ok(prepared)
    }

    /// ENG-130's step 5, before the window: the realm's settings file (SET-033) and its realm file (LCH-030, for
    /// PLAT-013's title), and the launch token (LCH-030). It opens neither the release nor the profile: the loading
    /// context does that, through [`PreparedSettings::load_content`] (Q-1627).
    ///
    /// Only developer mode skips the build-and-content and launch-token checks (ENG-081). A developer build
    /// started without it checks both, as a release build does (ENG-080).
    pub fn prepare_for_launch(
        &self,
        paths: &Paths,
        token: Option<&LaunchToken>,
        now: impl FnOnce() -> SystemTime,
    ) -> Result<PreparedSettings, CliError> {
        let developer = self.developer;
        let mut prepared = self.open_settings(paths)?;
        prepared.startup.launch_token_valid = developer;
        if self.content.is_empty()
            && let Some(id) = &self.realm
        {
            let realm_paths = paths
                .for_realm(id)
                .map_err(|error| CliError::Startup(error.to_string()))?;
            if !developer {
                prepared.startup.launch_token_valid = startup::valid_token(realm_paths.cache(), token, now());
            }
            if let Some(pending) = &mut prepared.pending {
                pending.installed = Some((realm_paths, id.clone()));
            }
        }
        Ok(prepared)
    }

    /// The realm's settings file, read now with the schema defaults (SET-033, SET-039), and its realm file. The
    /// flags are checked against the schema; `custom.*` ones wait for the profile.
    fn open_settings(&self, paths: &Paths) -> Result<PreparedSettings, CliError> {
        let startup = |error: &dyn std::fmt::Display| CliError::Startup(error.to_string());
        let defaults = Profile::defaults(
            &profile_schema().map_err(|error| startup(&error))?,
            &engine_tables().map_err(|error| startup(&error))?,
        );
        let realm_paths = self
            .realm
            .as_ref()
            .map(|id| paths.for_realm(id).map(|realm_paths| (realm_paths, id)))
            .transpose()
            .map_err(|error| startup(&error))?;
        let root = realm_paths.as_ref().map_or_else(
            || paths.settings().join("_dev"),
            |(realm_paths, _)| realm_paths.settings().to_owned(),
        );
        // ENG-130: the realm's file is read now; its I/O waits for the pool that starts after the window.
        let mut store = SettingsStore::open_for_pool(root, &defaults, self.developer);
        store.stage_flags(&self.flags.without_custom(), &defaults)?;
        // PLAT-013: the title is the realm file's `name`, read beside the settings file (LCH-030).
        let realm_file = realm_paths.and_then(|(realm_paths, id)| {
            startup::read_realm_file(&realm_paths, id)
                .inspect_err(|error| {
                    tracing::warn!(realm = id.as_str(), %error, "could not read the realm file");
                })
                .ok()
        });
        Ok(PreparedSettings {
            store,
            realm: self.realm.clone(),
            realm_file,
            installed_realm: None,
            startup: StartupChecks {
                developer: self.developer,
                manifests_match: true,
                launch_token_valid: false,
            },
            profile: None,
            source: Content::mount(&[]).map_err(|error| startup(&error))?,
            content_error: None,
            languages: None,
            launcher_language: self.launcher_language.clone(),
            developer: self.developer,
            profile_installed: false,
            pending: Some(PendingContent {
                installed: None,
                content: self.content.clone(),
                flags: self.flags.clone(),
            }),
        })
    }
}

/// What ENG-130's start-up loading context opens once the window exists.
#[derive(Debug)]
struct PendingContent {
    /// The launcher's installed realm, whose current release is opened from the cache (PKG-070).
    installed: Option<(RealmPaths, RealmId)>,
    /// The `--content` folder packages or release (ENG-081).
    content: Vec<PathBuf>,
    /// Every `--setting` flag, checked again against the profile's schema (SET-038).
    flags: SettingFlags,
}

#[derive(Debug)]
pub struct PreparedSettings {
    pub store: SettingsStore,
    pub realm: Option<RealmId>,
    /// The realm file read before the window (LCH-030), for the title (PLAT-013).
    realm_file: Option<Realm>,
    pub installed_realm: Option<Realm>,
    pub startup: StartupChecks,
    pub profile: Option<Profile>,
    pub source: Arc<Content>,
    content_error: Option<String>,
    languages: Option<Vec<String>>,
    launcher_language: Option<String>,
    developer: bool,
    profile_installed: bool,
    /// Until [`Self::load_content`]: the release and profile to open.
    pending: Option<PendingContent>,
}

/// The window title before a realm file is read, or when none is (PLAT-013).
pub const FALLBACK_WINDOW_TITLE: &str = "Crescent Siege";

impl PreparedSettings {
    /// The window title: the realm file's display `name` (PLAT-013, PKG-001), read before the window and before any
    /// content loads (ENG-130), else [`FALLBACK_WINDOW_TITLE`].
    pub fn window_title(&self) -> &str {
        self.realm_file
            .as_ref()
            .map_or(FALLBACK_WINDOW_TITLE, Realm::name)
    }

    /// Whether the start-up names content to load: a realm or `--content` packages.
    pub fn names_content(&self) -> bool {
        self.realm.is_some()
            || self.profile.is_some()
            || self
                .pending
                .as_ref()
                .is_some_and(|pending| !pending.content.is_empty())
    }

    /// ENG-130's start-up loading context, GST-020 steps 1 and 3: opens the installed release from the cache (or the
    /// `--content` packages), then loads the profile and checks every flag against its schema. A release that does
    /// not open fails GST-020 step 1 (`startup.outdated`); content that does not load fails step 3
    /// (`startup.invalid_data`); both show as boxes, not errors. Only the first call does anything.
    pub fn load_content(&mut self) -> Result<(), CliError> {
        let Some(pending) = self.pending.take() else {
            return Ok(());
        };
        let startup = |error: &dyn std::fmt::Display| CliError::Startup(error.to_string());
        let content_error = |error: &dyn std::fmt::Display| CliError::Content(error.to_string());
        let schema = profile_schema().map_err(|error| startup(&error))?;
        let tables = engine_tables().map_err(|error| startup(&error))?;
        let defaults = Profile::defaults(&schema, &tables);
        let mut release = None;
        if let Some((realm_paths, id)) = &pending.installed {
            match startup::open_installed(realm_paths, id, !self.developer) {
                Ok((realm, source)) => {
                    self.installed_realm = Some(realm);
                    release = Some(source);
                }
                Err(error) => {
                    self.startup.manifests_match = self.developer;
                    tracing::warn!(realm = id.as_str(), %error, "could not open installed release");
                }
            }
        }
        let source = match release {
            Some(source) => Ok(source),
            None => Content::mount(&pending.content).map_err(|error| content_error(&error)),
        };
        let (source, mount_error) = match source {
            Ok(source) => (source, None),
            Err(error) => (
                Content::mount(&[]).map_err(|error| startup(&error))?,
                Some(error.to_string()),
            ),
        };
        let load_profile = || -> Result<_, CliError> {
            if pending.content.is_empty() && !matches!(source.as_ref(), Content::Release { .. }) {
                return Ok((None, None));
            }
            let languages = source
                .list("strings/")
                .map_err(|error| content_error(&error))?
                .iter()
                .filter_map(|id| {
                    let (language, entry) = id.strip_prefix("strings/")?.split_once('/')?;
                    (!entry.contains('/') && entry.ends_with(".csstr"))
                        .then(|| language_key(language).ok())
                        .flatten()
                })
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let profile = match source.read(cs_profile::MANIFEST_ID, cs_profile::MAX_FILE_BYTES) {
                Ok(_) => load_item_profile(source.as_ref(), &schema, &tables)
                    .map(|(items, _)| items.profile().clone())
                    .map_err(|error| content_error(&error))?,
                Err(SourceError::NotFound(_)) => defaults.clone(),
                Err(error) => return Err(content_error(&error)),
            };
            Ok((Some(profile), Some(languages)))
        };
        let ((profile, languages), content_error) = match load_profile() {
            Ok(loaded) => (loaded, mount_error),
            Err(error) => ((None, None), Some(error.to_string())),
        };
        if let Some(profile) = &profile {
            self.store.stage_flags(&pending.flags, profile)?;
        } else {
            self.store.set_flags(&pending.flags)?;
        }
        let number = source.release_number();
        if number != 0 {
            tracing::info!(release = number, "content release loaded");
            cs_platform::crash::context().set_release(Some(number.to_string()));
        }
        self.source = source;
        self.profile = profile;
        self.languages = languages;
        self.content_error = content_error;
        Ok(())
    }

    pub fn front_content(&self, fallback: &Profile) -> Result<FrontContent, ContentError> {
        if let Some(error) = &self.content_error {
            return Err(ContentError::Data(error.clone().into()));
        }
        let profile = self.profile.clone().unwrap_or_else(|| fallback.clone());
        FrontContent::load(profile, self.source.as_ref())
    }

    /// ENG-130's start-up loading context for the settings, once the window exists: [`Self::load_content`] (GST-020
    /// steps 1 and 3), the profile into the store, then SET-039's one-time move of the window, which `display`
    /// opened with the stored values or the schema defaults, to the profile's display defaults (Q-1627).
    pub fn finish_loading(
        &mut self,
        display: &mut Display,
        platform: &mut impl DisplayPlatform,
        now: Duration,
    ) -> Result<Option<DisplayNotice>, CliError> {
        self.load_content()?;
        self.install_profile(None, None);
        let document = self
            .profile
            .as_ref()
            .and_then(Profile::settings)
            .map(|settings| &settings.document);
        Ok(display.profile_loaded(&mut self.store, document, platform, now))
    }

    /// Installs the loaded profile into the settings store (GST-020 step 3). Only the first call after
    /// [`Self::load_content`] has an effect. The client calls it in the loading context, after the window: the first
    /// window had the stored values or the schema defaults, and SET-039 moves it once to the profile's defaults.
    /// Limits left `None` keep what the store already knows (the window's display catalog).
    pub fn install_profile(&mut self, exclusive_fullscreen: Option<bool>, monitors: Option<Vec<String>>) {
        if self.pending.is_some() || std::mem::replace(&mut self.profile_installed, true) {
            return;
        }
        let known = self.store.runtime_limits();
        let exclusive_fullscreen = exclusive_fullscreen.or(known.exclusive_fullscreen);
        let monitors = monitors.or_else(|| known.monitors.clone());
        self.store.set_runtime_limits(RuntimeLimits {
            languages: self.languages.clone(),
            developer: self.developer,
            exclusive_fullscreen,
            monitors,
            ..RuntimeLimits::default()
        });
        if let Some(profile) = self.profile.as_ref() {
            self.store.install_profile(profile);
        }
    }

    pub fn language(&self) -> String {
        let default = self.profile.as_ref().map_or(
            cs_formats::strings::DEFAULT_LANGUAGE,
            cs_profile::engine::fonts::default_language,
        );
        self.store
            .language(self.launcher_language.as_deref(), &preferred_languages(), default)
    }
}

pub fn run_command(args: &[OsString], mut out: impl Write) -> Result<(), CliError> {
    let startup = |error: &dyn std::fmt::Display| CliError::Startup(error.to_string());
    match args.split_first() {
        Some((command, [])) if command == "schema" => {
            let registry = profile_schema().map_err(|error| startup(&error))?;
            let tables = engine_tables().map_err(|error| startup(&error))?;
            let defaults = Profile::defaults(&registry, &tables);
            write_schema(&settings_schema::schema(&defaults), &mut out).map_err(|error| startup(&error))
        }
        Some((command, rest)) if command == "dump" => {
            let (options, remaining) = SettingsOptions::extract(rest)?;
            if !remaining.is_empty() {
                return Err(CliError::Usage("unexpected settings dump argument".into()));
            }
            let paths = Paths::discover().map_err(|error| startup(&error))?;
            let mut settings = options.prepare(&paths)?;
            settings.install_profile(None, None);
            write_dump(&settings.store, &mut out).map_err(|error| startup(&error))
        }
        _ => Err(CliError::Usage(
            "expected settings schema or settings dump".into(),
        )),
    }
}

fn write_schema(schema: &Schema, mut out: impl Write) -> io::Result<()> {
    for (key, row) in schema {
        let default = row.default.as_ref().map_or("-".into(), Value::to_string);
        let inherited = row
            .default_from
            .map_or(String::new(), |key| format!(" inherited={key}"));
        writeln!(
            out,
            "{key}\ttype={:?}\tdefault={default}\tscope={:?}\tapplies={:?}\tpreview={}{}",
            row.ty, row.scope, row.applies, row.preview, inherited
        )?;
    }
    Ok(())
}

pub(crate) fn write_dump(store: &SettingsStore, mut out: impl Write) -> io::Result<()> {
    for (key, definition) in store.schema() {
        if definition.scope == Scope::Realm {
            if let Some(entry) = store.effective(key) {
                writeln!(out, "{key} = {} # {}", entry.value, entry.source.label())?;
            } else {
                writeln!(out, "# {key} is unset (schema)")?;
            }
        }
    }
    Ok(())
}

/// Native startup dialog where a desktop is available. The error is also logged by the caller.
pub fn show_startup_error(message: &str) -> bool {
    let mut command = if cfg!(target_os = "windows") {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-Command", "Add-Type -AssemblyName PresentationFramework; [void][System.Windows.MessageBox]::Show($env:CS_STARTUP_MESSAGE, 'Crescent Siege')"]);
        command.env("CS_STARTUP_MESSAGE", message);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = Command::new("/usr/bin/osascript");
        command.args([
            "-e",
            "on run argv",
            "-e",
            "display alert \"Crescent Siege\" message (item 1 of argv) as critical",
            "-e",
            "end run",
            "--",
            message,
        ]);
        command
    } else {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        let mut command = Command::new("zenity");
        command
            .args(["--error", "--no-markup", "--title=Crescent Siege"])
            .arg(format!("--text={message}"));
        command
    };
    let shown = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !shown && cfg!(target_os = "linux") {
        return Command::new("kdialog")
            .args(["--title", "Crescent Siege", "--error", message])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
    }
    shown
}

fn preferred_languages() -> Vec<String> {
    if cfg!(target_os = "windows") {
        return command_languages(
            "powershell.exe",
            &["-NoProfile", "-Command", "(Get-WinUserLanguageList).LanguageTag"],
        );
    }
    if cfg!(target_os = "macos") {
        return command_languages("/usr/bin/defaults", &["read", "-g", "AppleLanguages"]);
    }
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok().filter(|s| !s.is_empty()));
    std::env::var("LANGUAGE")
        .ok()
        .iter()
        .flat_map(|list| list.split(':'))
        .chain(locale.as_deref())
        .filter_map(|s| {
            let tag = s.split(['.', '@']).next()?.replace('_', "-");
            (tag != "POSIX").then(|| language_key(&tag).ok()).flatten()
        })
        .collect()
}

fn command_languages(program: impl AsRef<Path>, args: &[&str]) -> Vec<String> {
    Command::new(program.as_ref())
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|output| {
            output
                .lines()
                .filter_map(|line| language_key(line.trim().trim_end_matches(',').trim_matches('"')).ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    /// T-SET-01: `cs-client settings schema` prints one row per key of the schema, with its type, default, scope,
    /// applies and preview; extra arguments and other commands are usage errors (exit code 2).
    #[test]
    fn t_set_01_settings_schema_lists_every_key_and_other_commands_are_usage_errors() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let schema = settings_schema::schema(&profile);
        let mut out = Vec::new();
        run_command(&os(&["schema"]), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let keys: Vec<_> = text
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(key, _)| key)
            .collect();
        assert_eq!(keys, schema.keys().map(String::as_str).collect::<Vec<_>>());
        let lines: Vec<_> = text.lines().collect();
        for row in [
            "video.brightness\ttype=Float { min: 0.5, max: 2.0, step: 0.05, auto: false }\tdefault=1.0\tscope=Realm\tapplies=Frame\tpreview=true",
            "video.resolution\ttype=Pair { repr: U16, min: 640, max: 16384 }\tdefault=[1280, 720]\tscope=Realm\tapplies=Confirm\tpreview=false",
            "audio.effects\ttype=Bool\tdefault=true\tscope=Realm\tapplies=Frame\tpreview=false inherited=audio.defaults.effects",
        ] {
            assert!(lines.contains(&row), "{row}");
        }

        for args in [&["schema", "extra"][..], &["dump", "--unknown"], &["list"], &[]] {
            let error = run_command(&os(args), Vec::new()).unwrap_err();
            assert_eq!(error.code(), 2, "{args:?}: {error}");
        }
    }

    // SET-038: at most 64 flags, TOML values, unknown and `state.*` keys and bad values refused,
    // out-of-range values clamped.
    #[test]
    fn set_038_setting_flags_parse_validate_and_clamp() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let schema = settings_schema::schema(&profile);
        let flags: Vec<String> = (0..65).map(|_| "video.vsync=false".to_owned()).collect();
        assert!(SettingFlags::parse(flags.iter().take(64).map(String::as_str)).is_ok());
        assert!(matches!(
            SettingFlags::parse(flags.iter().map(String::as_str)),
            Err(FlagError::TooMany)
        ));
        assert!(matches!(
            SettingFlags::parse(["video.vsync"]),
            Err(FlagError::Syntax)
        ));
        assert!(matches!(
            SettingFlags::parse(["video.vsync=not toml"]),
            Err(FlagError::Invalid(_))
        ));
        let invalid = |flag: &str| {
            SettingFlags::parse([flag])
                .unwrap()
                .validate(&schema)
                .unwrap_err()
        };
        assert!(matches!(invalid("video.unknown=1"), FlagError::Unknown(_)));
        assert!(matches!(
            invalid("state.hotkeys_layout=1"),
            FlagError::Remembered(_)
        ));
        assert!(matches!(invalid("video.vsync='yes'"), FlagError::Invalid(_)));

        let values = SettingFlags::parse(["video.vsync=false", "video.frame_cap=1000"])
            .unwrap()
            .validate(&schema)
            .unwrap();
        assert_eq!(values["video.vsync"], Value::Boolean(false));
        assert_eq!(values["video.frame_cap"], Value::Integer(500));
    }

    #[test]
    fn eng_081_142_developer_flags_imply_developer_mode_and_a_release_build_refuses_them() {
        for args in [&["--dev"][..], &["--content", "folder"], &["--content=folder"]] {
            let flag = args[0].split('=').next().unwrap();
            let result = SettingsOptions::extract(&os(args));
            assert_eq!(result.is_ok(), cfg!(feature = "dev"), "{flag}");
            match result {
                Ok((options, remaining)) => {
                    assert!(options.is_developer(), "{flag} did not imply developer mode");
                    assert!(remaining.is_empty());
                }
                Err(error) => {
                    assert_eq!(error.code(), 2);
                    assert!(error.to_string().contains(flag), "{error}");
                }
            }
        }
        // main.rs turns a parsed --fixed-dt, --front-stub or --stats-file into developer mode through this call.
        let mut options = SettingsOptions::default();
        let enabled = options.enable_developer_mode("--fixed-dt");
        assert_eq!(enabled.is_ok(), cfg!(feature = "dev"));
        assert_eq!(options.is_developer(), cfg!(feature = "dev"));
        if let Err(error) = enabled {
            assert_eq!(error.code(), 2);
            assert!(error.to_string().contains("--fixed-dt"));
        }

        // A developer build started without a developer flag is not in developer mode.
        let (options, remaining) = SettingsOptions::extract(&os(&["--headless"])).unwrap();
        assert!(!options.is_developer());
        assert_eq!(remaining, os(&["--headless"]));
    }

    mod launch {
        #![allow(clippy::unwrap_used)]

        use std::fs;

        use base64::{Engine, engine::general_purpose::STANDARD};
        use cs_pack_core::{
            AssetKind, BlobStore, Channel, ClientVersions, Limits, PackageAsset, PackageBuilder,
            ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey, sign_release,
        };
        use cs_platform::paths::Platform;
        use cs_platform::window::{DisplayCapabilities, MonitorInfo, PixelSize, VideoModeInfo, WindowMode};
        use semver::Version;
        use tempfile::TempDir;
        use time::OffsetDateTime;

        use super::*;
        use crate::settings::display::{DisplaySnapshot, Target, initial_window};

        const REALM: &str = "synthetic-realm";
        const TOKEN: &[u8; 64] = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        /// A portable install with one installed realm and its current release, signed by the realm's
        /// content key or, with `trusted` false, by another key so that the build-and-content check fails.
        struct Install {
            root: TempDir,
            paths: Paths,
        }

        impl Install {
            fn new(trusted: bool) -> Self {
                Self::with_profile(trusted, None)
            }

            /// As [`Self::new`], with a profile whose `profile/ui/settings.toml` is `settings_toml` (SET-040).
            fn with_profile(trusted: bool, settings_toml: Option<&str>) -> Self {
                let root = tempfile::tempdir().unwrap();
                fs::write(root.path().join("portable.toml"), "").unwrap();
                let settings = root.path().join("settings").join(REALM);
                let cache = root.path().join("cache").join(REALM);
                fs::create_dir_all(&settings).unwrap();
                fs::create_dir_all(cache.join("releases")).unwrap();
                let key = SecretKey::generate().unwrap();
                let public = key.public_key();
                fs::write(
                    settings.join("realm.csrealm"),
                    format!(
                        "id = '{REALM}'\nname = 'Synthetic'\ncontent_url = 'https://example.invalid/'\n\
                         content_keys = [{{ id = '{}', key = '{}' }}]\n\
                         [login]\nhost = 'example.invalid'\nport = 12345\n",
                        public.id(),
                        STANDARD.encode(public.as_bytes()),
                    ),
                )
                .unwrap();

                let store = BlobStore::new(&cache, Limits::default());
                let mut package =
                    PackageBuilder::new(&store, "synthetic".parse().unwrap(), Version::new(1, 0, 0));
                package
                    .add_asset(PackageAsset {
                        id: "sample.bin".parse().unwrap(),
                        kind: AssetKind::Raw,
                        format: 1,
                        role: Role::Client,
                        bytes: b"synthetic asset",
                        already_compressed: false,
                    })
                    .unwrap();
                if let Some(settings_toml) = settings_toml {
                    for (id, bytes) in [
                        (
                            cs_profile::MANIFEST_ID,
                            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n",
                        ),
                        ("profile/ui/settings.toml", settings_toml),
                    ] {
                        package
                            .add_asset(PackageAsset {
                                id: id.parse().unwrap(),
                                kind: AssetKind::Profile,
                                format: 1,
                                role: Role::Both,
                                bytes: bytes.as_bytes(),
                                already_compressed: false,
                            })
                            .unwrap();
                    }
                }
                let (manifest, manifest_hash) = package.build().unwrap();
                let build: Version = env!("CARGO_PKG_VERSION").parse().unwrap();
                let release = ReleaseManifest::new(
                    ReleaseIdentity {
                        realm: REALM.parse().unwrap(),
                        channel: Channel::default(),
                        release: 1.try_into().unwrap(),
                    },
                    OffsetDateTime::UNIX_EPOCH,
                    vec![ReleasePackage {
                        name: manifest.name().clone(),
                        version: manifest.version().clone(),
                        manifest_hash,
                    }],
                    ClientVersions {
                        minimum: build.clone(),
                        recommended: build,
                    },
                )
                .unwrap()
                .encode_zstd(store.limits())
                .unwrap();
                let other = SecretKey::generate().unwrap();
                let signer = if trusted { &key } else { &other };
                fs::write(cache.join("releases/live-1.release"), &release).unwrap();
                fs::write(
                    cache.join("releases/live-1.release.sig"),
                    sign_release(&release, &[signer]).unwrap(),
                )
                .unwrap();
                fs::write(cache.join("current"), "live 1\n").unwrap();

                let paths = Paths::resolve(&root.path().join("cs-client"), Platform::Linux, || {
                    Err(io::Error::other("the fixture uses portable paths"))
                })
                .unwrap();
                Self { root, paths }
            }

            fn write_token(&self) -> LaunchToken {
                fs::write(
                    self.root.path().join("cache").join(REALM).join("launch-token"),
                    TOKEN,
                )
                .unwrap();
                LaunchToken::parse(TOKEN).unwrap()
            }

            /// Start-up to the end of the loading context: the settings before the window, then the content.
            fn launch(&self, options: &SettingsOptions, token: Option<&LaunchToken>) -> PreparedSettings {
                let mut prepared = options
                    .prepare_for_launch(&self.paths, token, SystemTime::now)
                    .unwrap();
                prepared.load_content().unwrap();
                prepared
            }
        }

        fn options(args: &[&str]) -> SettingsOptions {
            let (options, remaining) = SettingsOptions::extract(&os(args)).unwrap();
            assert!(remaining.is_empty());
            options
        }

        /// Without developer mode, every build checks the token and the release: a `dev`-feature build
        /// (as this test binary usually is) behaves as a release build here.
        #[test]
        fn eng_080_without_developer_mode_a_developer_build_checks_token_and_content() {
            let options = options(&["--realm", REALM]);
            assert!(!options.is_developer());

            let install = Install::new(true);
            let prepared = install.launch(&options, None);
            assert!(!prepared.startup.developer);
            assert!(prepared.startup.manifests_match);
            assert!(
                !prepared.startup.launch_token_valid,
                "the launch-token check was skipped"
            );
            assert_eq!(prepared.startup.failure(), Some("startup.use_launcher"));

            let token = install.write_token();
            let prepared = install.launch(&options, Some(&token));
            assert!(prepared.startup.launch_token_valid);
            assert_eq!(prepared.startup.failure(), None);

            // The build-and-content check runs: a release signed by an untrusted key is refused.
            let install = Install::new(false);
            let token = install.write_token();
            let prepared = install.launch(&options, Some(&token));
            assert!(
                !prepared.startup.manifests_match,
                "the build-and-content check was skipped"
            );
            assert!(prepared.installed_realm.is_none());
            assert_eq!(prepared.startup.failure(), Some("startup.outdated"));
        }

        /// PLAT-013: the window title is the installed realm file's display name; before a realm file is
        /// read, or without one, it is neutral.
        #[test]
        fn plat_013_window_title_comes_from_the_realm_file() {
            let install = Install::new(true);
            let prepared = install.launch(&options(&["--realm", REALM]), None);
            assert!(prepared.installed_realm.is_some());
            assert_eq!(prepared.window_title(), "Synthetic");

            let prepared = install.launch(&options(&[]), None);
            assert!(prepared.installed_realm.is_none());
            assert_eq!(prepared.window_title(), FALLBACK_WINDOW_TITLE);
        }

        /// PLAT-013, ENG-130 (Q-1627): the settings read before the window include the realm file beside the
        /// settings file (LCH-030), so the title is its `name` before any content loads: neither the release nor the
        /// profile is open yet, and a release that will not open keeps the title.
        #[test]
        fn plat_013_eng_130_the_title_is_the_realm_files_name_before_any_content_loads() {
            let options = options(&["--realm", REALM]);
            for trusted in [true, false] {
                let install = Install::new(trusted);
                let token = install.write_token();
                let prepared = options
                    .prepare_for_launch(&install.paths, Some(&token), SystemTime::now)
                    .unwrap();
                assert_eq!(prepared.window_title(), "Synthetic", "trusted: {trusted}");
                assert_eq!(
                    prepared.source.release_number(),
                    0,
                    "the release opened before the window"
                );
                assert!(
                    prepared.installed_realm.is_none(),
                    "the release opened before the window"
                );
                assert!(prepared.profile.is_none(), "the profile loaded before the window");
            }
        }

        /// A display with one 1920 × 1080 monitor that makes every change it is asked for and records it.
        #[derive(Default)]
        struct Screen {
            applied: Vec<WindowMode>,
        }

        impl DisplayPlatform for Screen {
            fn snapshot(&self) -> DisplaySnapshot {
                DisplaySnapshot {
                    monitors: vec![MonitorInfo {
                        name: Some("Synthetic".into()),
                        position: (0, 0),
                        size: PixelSize::new(1920, 1080),
                        work_area: None,
                        primary: true,
                        current: true,
                        scale_factor: 1.0,
                        refresh_millihertz: Some(60_000),
                        video_modes: vec![VideoModeInfo {
                            size: PixelSize::new(1920, 1080),
                            bit_depth: 32,
                            refresh_millihertz: 60_000,
                        }],
                    }],
                    capabilities: DisplayCapabilities {
                        exclusive_fullscreen: true,
                    },
                    window_size: PixelSize::new(1280, 720),
                }
            }

            fn apply(&mut self, target: &Target, _: Option<[i32; 2]>) -> bool {
                self.applied.push(target.mode.clone());
                true
            }

            fn ready(&mut self, _: &Target, _: PixelSize) -> bool {
                true
            }

            fn position(&self) -> Option<[i32; 2]> {
                None
            }

            fn window_size(&self) -> PixelSize {
                PixelSize::new(1280, 720)
            }

            fn window_visible(&self) -> bool {
                true
            }
        }

        /// T-SET-16, SET-039, ENG-130 (Q-1627): on a first start the profile's `video.window_mode` default
        /// (borderless) differs from the schema's (windowed). The window opens with the schema value, because the
        /// profile loads only in the loading context; once it has loaded, the window switches once to the profile's
        /// value, with no confirmation, and nothing is stored.
        #[test]
        fn t_set_16_a_first_start_opens_with_the_schema_value_then_switches_once() {
            let install =
                Install::with_profile(true, Some("[defaults]\n'video.window_mode' = 'borderless'\n"));
            let token = install.write_token();
            let mut prepared = options(&["--realm", REALM])
                .prepare_for_launch(&install.paths, Some(&token), SystemTime::now)
                .unwrap();
            // Before the window: the schema's values.
            assert_eq!(
                initial_window(&prepared.store),
                WindowMode::Windowed {
                    size: Some(PixelSize::new(1280, 720))
                }
            );
            let mut screen = Screen::default();
            let (mut display, notice) =
                Display::start(&mut prepared.store, None, &mut screen, Duration::ZERO).unwrap();
            assert_eq!(notice, None);
            assert!(
                matches!(screen.applied.as_slice(), [WindowMode::Windowed { .. }]),
                "{:?}",
                screen.applied
            );
            assert_eq!(
                prepared.store.effective("video.window_mode").unwrap().value,
                Value::String("windowed".into())
            );

            // The loading context: the release and the profile, then the one-time switch.
            let moved = prepared
                .finish_loading(&mut display, &mut screen, Duration::from_millis(100))
                .unwrap();
            assert_eq!(moved, None);
            assert_eq!(prepared.startup.failure(), None);
            assert!(prepared.profile.is_some());
            assert!(
                matches!(
                    screen.applied.as_slice(),
                    [WindowMode::Windowed { .. }, WindowMode::Borderless { .. }]
                ),
                "{:?}",
                screen.applied
            );
            let effective = prepared.store.effective("video.window_mode").unwrap();
            assert_eq!(effective.value, Value::String("borderless".into()));
            assert_eq!(effective.source, crate::settings::store::Source::Profile);

            // Once: later frames and a second call change nothing, and no confirmation is asked.
            for second in 1..4 {
                let notices = display.tick(&mut prepared.store, &mut screen, Duration::from_secs(second));
                assert!(notices.is_empty(), "{notices:?}");
            }
            assert_eq!(
                prepared
                    .finish_loading(&mut display, &mut screen, Duration::from_secs(5))
                    .unwrap(),
                None
            );
            assert_eq!(screen.applied.len(), 2, "{:?}", screen.applied);
            assert_eq!(display.confirmation_seconds(), None);

            // Nothing stored: no settings file entry and no recovery marker.
            let marker = prepared.store.display_pending_path();
            let settings = marker.with_file_name("settings.toml");
            assert!(prepared.store.quit_and_wait());
            assert!(!marker.exists());
            let stored = fs::read_to_string(&settings).unwrap_or_default();
            assert!(!stored.contains("window_mode"), "{stored}");
        }

        /// GST-006 (Q-1709): a headless boot that the start-up check stops (GST-020's box, here an untrusted release
        /// and a missing launch token) exits 3; one that passes it reaches Login and exits 0. The virtual clock runs.
        #[test]
        fn gst_006_a_headless_boot_the_start_up_check_stops_exits_3() {
            let options = options(&["--realm", REALM]);
            let boot = |prepared: PreparedSettings| {
                crate::run_headless(
                    prepared,
                    None,
                    Some("0.02".parse().unwrap()),
                    None,
                    Duration::from_millis(100),
                    cs_engine::pacing::PacingConfig::default(),
                    &cs_engine::tasks::PoolConfig::default(),
                    cs_engine::assets::manager::AssetConfig::default(),
                    crate::front::FrameLimits::DEFAULT,
                    Duration::from_millis(30),
                    0,
                    crate::startup::StartupTrace::default(),
                )
                .unwrap()
            };
            let install = Install::new(true);
            let token = install.write_token();
            assert_eq!(boot(install.launch(&options, Some(&token))), 0);

            let untrusted = Install::new(false);
            let token = untrusted.write_token();
            let prepared = untrusted.launch(&options, Some(&token));
            assert_eq!(prepared.startup.failure(), Some("startup.outdated"));
            assert_eq!(boot(prepared), crate::HEADLESS_STARTUP_STOPPED);
            assert_eq!(crate::HEADLESS_STARTUP_STOPPED, 3);

            let prepared = Install::new(true).launch(&options, None);
            assert_eq!(prepared.startup.failure(), Some("startup.use_launcher"));
            assert_eq!(boot(prepared), 3);
        }

        /// `--dev`, or a flag that implies developer mode, skips both checks (ENG-081).
        #[test]
        fn eng_081_developer_mode_skips_token_and_content_checks() {
            if !cfg!(feature = "dev") {
                return;
            }
            let mut implied = options(&["--realm", REALM]);
            implied.enable_developer_mode("--fixed-dt").unwrap();
            for (flag, options) in [
                ("--dev", options(&["--dev", "--realm", REALM])),
                ("--fixed-dt", implied),
            ] {
                assert!(options.is_developer(), "{flag}");
                for trusted in [true, false] {
                    let install = Install::new(trusted);
                    let prepared = install.launch(&options, None);
                    let checks = &prepared.startup;
                    assert!(checks.developer, "{flag}");
                    assert!(checks.launch_token_valid, "{flag}: token checked");
                    assert!(checks.manifests_match, "{flag}: content checked");
                    assert_eq!(checks.failure(), None, "{flag}");
                    assert!(prepared.installed_realm.is_some(), "{flag}: release not opened");
                    assert_eq!(prepared.source.release_number(), 1, "{flag}");
                }
            }
        }

        /// ENG-130, GST-021, ENG-122: the headless client opens its threads and the loading context after the
        /// settings, runs start-up on the virtual clock and stops at Login with code 0. In developer mode it
        /// writes the statistics file it was given; otherwise it never creates one.
        #[test]
        fn eng_130_headless_boot_stops_at_login_and_writes_statistics_only_in_developer_mode() {
            if !cfg!(feature = "dev") {
                return;
            }
            let install = Install::new(true);
            let token = install.write_token();
            let run = |args: &[&str], stats: &std::path::Path| {
                let prepared = options(args)
                    .prepare_for_launch(&install.paths, Some(&token), SystemTime::now)
                    .unwrap();
                crate::run_headless(
                    prepared,
                    None,
                    Some("0.05".parse().unwrap()),
                    Some(stats.to_owned()),
                    Duration::from_millis(100),
                    cs_engine::pacing::PacingConfig::default(),
                    &cs_engine::tasks::PoolConfig::new(1, 1_024, 64).unwrap(),
                    cs_engine::assets::manager::AssetConfig::default(),
                    crate::front::FrameLimits::default(),
                    Duration::ZERO,
                    1,
                    crate::startup::StartupTrace::default(),
                )
            };

            let player = install.root.path().join("player-stats.txt");
            assert_eq!(run(&["--realm", REALM], &player).unwrap(), 0);
            assert!(!player.exists(), "a player run wrote statistics");

            let developer = install.root.path().join("developer-stats.txt");
            assert_eq!(run(&["--dev", "--realm", REALM], &developer).unwrap(), 0);
            let written = fs::read_to_string(&developer).unwrap();
            assert_eq!(
                written.lines().next(),
                Some(crate::stats::file::header().as_str())
            );
        }
    }
}
