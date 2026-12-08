//! Layered, schema-checked program configuration (ARCH-060 through ARCH-064).
//!
//! TOML keys live in `[section]` tables. Environment overrides use
//! `CS_SECTION_KEY` and command-line overrides use `--set section.key=value`.
//! Declare `[[section]]` tables with [`Registry::with_repeatable_sections`].
//! Each array element uses the same keys and defaults. The file determines the
//! number and order of entries. A missing section has zero entries. Environment
//! and command-line overrides apply only to single-table sections.
//! Schema output lists repeatable keys as `section[].key`. Dumps include each
//! key's source and use zero-based indices, as do validation errors.
//! Text overrides and defaults use literal strings for string, path and enum
//! keys, a TOML array for string lists, and an integer with units for durations
//! (for example, `250ms` or `5s`). Secrets use `file:path` or `env:NAME`.
//! A relative secret file path in TOML is relative to the configuration file.
//! [`Kind::OptionalSecret`] accepts an empty string, represented by
//! [`Value::UnsetSecret`]. Loading a configured reference reads its payload.
//! A dump displays optional secret references without reading their payloads.
//! Unknown environment keys are checked under the registered section prefixes.
//! A variable named by a winning secret reference is a payload source and may
//! not also be a registered configuration override.
//!
//! For example, this registry accepts any number of `[[worker]]` entries in
//! the configuration file. Access them with [`Config::repeatable_len`] and
//! [`Config::get_repeatable`].
//!
//! ```
//! use cs_platform::config::{Key, Kind, Registry};
//!
//! let registry: Registry = Registry::with_repeatable_sections(
//!     [
//!         Key::new("worker", "threads", Kind::Integer(1..=64), "4", "Worker threads."),
//!         Key::new("tls", "key", Kind::OptionalSecret, "", "TLS key reference."),
//!     ],
//!     ["worker"],
//! )?;
//! # Ok::<(), cs_platform::config::Error>(())
//! ```

mod value;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::fs::validate_utf8_path;
use value::{ParsedValue, SecretReference};

pub use value::{Kind, Secret, Value};

pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;

/// A key declared in program code.
#[derive(Clone)]
pub struct Key {
    section: &'static str,
    name: &'static str,
    kind: Kind,
    default: &'static str,
    description: &'static str,
}

impl Key {
    /// Declares one key. Section and key names use lowercase ASCII letters,
    /// digits and underscores. The default uses the text override syntax.
    pub const fn new(
        section: &'static str,
        name: &'static str,
        kind: Kind,
        default: &'static str,
        description: &'static str,
    ) -> Self {
        Self {
            section,
            name,
            kind,
            default,
            description,
        }
    }

    fn validate_value(
        &self,
        qualified: KeyPath<'_>,
        origin: Source,
        parsed: Option<ParsedValue>,
    ) -> Result<ParsedValue, Error> {
        parsed.ok_or_else(|| invalid_kind(qualified, origin, &self.kind))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("section", &self.section)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("description", &self.description)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Source {
    Default,
    File(PathBuf),
    Environment(String),
    Flag,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default"),
            Self::File(path) => write!(f, "file {path:?}"),
            Self::Environment(name) => write!(f, "environment {name}"),
            Self::Flag => f.write_str("flag --set"),
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid declaration for {key:?}: {problem}")]
    Declaration { key: String, problem: &'static str },
    #[error("{origin}: unknown configuration key {key:?}")]
    UnknownKey { key: String, origin: Source },
    #[error("{origin}: invalid value for {key:?}: {problem}")]
    InvalidValue {
        key: String,
        origin: Source,
        problem: String,
    },
    #[error("configuration file {path:?}: {problem}")]
    File { path: PathBuf, problem: String },
    #[error("{0}")]
    Usage(&'static str),
    #[error("could not write configuration output: {0}")]
    Output(#[source] io::Error),
}

fn invalid_value(key: impl fmt::Display, origin: Source, problem: impl Into<String>) -> Error {
    Error::InvalidValue {
        key: key.to_string(),
        origin,
        problem: problem.into(),
    }
}

fn invalid_kind(key: impl fmt::Display, origin: Source, kind: &Kind) -> Error {
    let problem = match kind {
        Kind::Secret => "expected a secret reference (file:path or env:NAME)".into(),
        Kind::OptionalSecret => {
            "expected an empty string or a secret reference (file:path or env:NAME)".into()
        }
        _ => format!(
            "expected {} with range or allowed values {}",
            kind.name(),
            kind.constraint()
        ),
    };
    invalid_value(key, origin, problem)
}

/// Selects the optional TOML layer and its maximum size in bytes.
/// A supplied file must exist. Use `None` to omit that layer.
#[derive(Clone, Copy, Debug)]
pub struct LoadOptions<'a> {
    pub file: Option<&'a Path>,
    pub max_file_bytes: u64,
}

impl Default for LoadOptions<'_> {
    fn default() -> Self {
        Self {
            file: None,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        }
    }
}

/// Scope for ordinary program configuration.
#[derive(Debug)]
pub struct Program;
/// Scope for operator-supplied realm configuration.
#[derive(Debug)]
pub struct Realm;
/// Scope for settings the player can edit.
#[derive(Debug)]
pub struct Player;
/// Scope for values supplied by a content profile.
#[derive(Debug)]
pub struct Profile;

pub type RealmConfig = Config<Realm>;
pub type PlayerSettings = Config<Player>;
pub type ProfileValues = Config<Profile>;

/// Client configuration keeps the three sources in independent typed stores.
#[derive(Debug)]
pub struct ClientConfig {
    pub realm: RealmConfig,
    pub player: PlayerSettings,
    pub profile: ProfileValues,
}

/// Creates and validates a program's configuration schema.
#[derive(Debug)]
pub struct Registry<S = Program> {
    sections: BTreeMap<&'static str, Section>,
    env_keys: BTreeMap<String, KeyPath<'static>>,
    scope: PhantomData<S>,
}

#[derive(Debug, Default)]
struct Section {
    keys: BTreeMap<&'static str, Key>,
    repeatable: bool,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct KeyPath<'a> {
    section: &'a str,
    index: Option<usize>,
    name: &'a str,
}

impl<'a> KeyPath<'a> {
    fn new(section: &'a str, index: Option<usize>, name: &'a str) -> Self {
        Self { section, index, name }
    }
}

impl fmt::Display for KeyPath<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.section)?;
        if let Some(index) = self.index {
            write!(f, "[{index}]")?;
        }
        write!(f, ".{}", self.name)
    }
}

impl<S> Registry<S> {
    pub fn new(keys: impl IntoIterator<Item = Key>) -> Result<Self, Error> {
        Self::with_repeatable_sections(keys, [])
    }

    /// Declares keys and names the sections that use TOML arrays of tables.
    /// Declare each section name once and give it at least one key.
    pub fn with_repeatable_sections(
        keys: impl IntoIterator<Item = Key>,
        repeatable_sections: impl IntoIterator<Item = &'static str>,
    ) -> Result<Self, Error> {
        let mut registry = Self {
            sections: BTreeMap::new(),
            env_keys: BTreeMap::new(),
            scope: PhantomData,
        };
        for name in repeatable_sections {
            let problem = if !identifier(name) {
                "section name must use lowercase ASCII letters, digits and underscores"
            } else if registry.sections.contains_key(name) {
                "duplicate repeatable section"
            } else {
                registry.sections.insert(
                    name,
                    Section {
                        repeatable: true,
                        ..Section::default()
                    },
                );
                continue;
            };
            return Err(Error::Declaration {
                key: name.into(),
                problem,
            });
        }
        for key in keys {
            let qualified = KeyPath::new(key.section, None, key.name);
            let section = registry.sections.entry(key.section).or_default();
            let env_name = format!("CS_{}_{}", key.section, key.name).to_ascii_uppercase();
            let problem = if !identifier(key.section) || !identifier(key.name) {
                Some("section and name must use lowercase ASCII letters, digits and underscores")
            } else if section.keys.contains_key(key.name) {
                Some("duplicate key")
            } else if !section.repeatable && registry.env_keys.contains_key(&env_name) {
                Some("duplicate environment variable mapping")
            } else if key.description.trim().is_empty() || key.description.contains(['\r', '\n']) {
                Some("expected a one-line description")
            } else {
                None
            };
            if let Some(problem) = problem {
                return Err(Error::Declaration {
                    key: qualified.to_string(),
                    problem,
                });
            }
            if key.kind.parse_text(key.default).is_none() {
                return Err(invalid_kind(qualified, Source::Default, &key.kind));
            }
            if !section.repeatable {
                registry.env_keys.insert(env_name, qualified);
            }
            section.keys.insert(key.name, key);
        }
        for (&name, section) in &registry.sections {
            if section.keys.is_empty() {
                return Err(Error::Declaration {
                    key: name.into(),
                    problem: "repeatable section must declare at least one key",
                });
            }
        }
        Ok(registry)
    }

    /// Loads from the process environment and explicit `section.key=value` overrides.
    pub fn load(&self, options: LoadOptions<'_>, overrides: &[&OsStr]) -> Result<Config<S>, Error> {
        self.load_config(options, &Environment::Process, overrides)
    }

    /// Loads with an injected environment, including variables named by secret references.
    pub fn load_with_env(
        &self,
        options: LoadOptions<'_>,
        environment: &BTreeMap<OsString, OsString>,
        overrides: &[&OsStr],
    ) -> Result<Config<S>, Error> {
        self.load_config(options, &Environment::Injected(environment), overrides)
    }

    fn load_config(
        &self,
        options: LoadOptions<'_>,
        environment: &Environment<'_>,
        overrides: &[&OsStr],
    ) -> Result<Config<S>, Error> {
        let layers = self.load_layers(options, environment, overrides)?;
        let mut sections = BTreeMap::<_, SectionEntries>::new();
        for (key, (parsed, origin)) in layers.values {
            let value = resolve_value(parsed, environment, key, &origin)?;
            sections
                .entry(key.section)
                .or_default()
                .entry(key.index)
                .or_default()
                .insert(key.name, Entry { value, origin });
        }
        Ok(Config {
            sections,
            repeatable_lengths: layers.repeatable_lengths,
            scope: PhantomData,
        })
    }

    fn load_layers(
        &self,
        options: LoadOptions<'_>,
        environment: &Environment<'_>,
        overrides: &[&OsStr],
    ) -> Result<LoadedLayers, Error> {
        let mut layers = LoadedLayers::default();
        for (&name, section) in &self.sections {
            if section.repeatable {
                layers.repeatable_lengths.insert(name, 0);
            } else {
                section.apply_defaults(&mut layers.values, name, None)?;
            }
        }
        if let Some(path) = options.file {
            self.apply_file(&mut layers, path, options.max_file_bytes)?;
        }
        let unknown = self.apply_environment(&mut layers.values, environment)?;
        for assignment in overrides {
            let assignment = assignment
                .to_str()
                .ok_or(Error::Usage("flag --set: expected UTF-8"))?;
            let (qualified, text) = assignment
                .split_once('=')
                .filter(|(key, _)| !key.is_empty())
                .ok_or(Error::Usage("flag --set: expected section.key=value"))?;
            let origin = Source::Flag;
            let (path, key) = self.lookup_override(qualified)?;
            let value = key.validate_value(path, origin.clone(), key.kind.parse_text(text))?;
            layers.values.insert(path, (value, origin));
        }
        self.check_secret_environment(&layers.values, unknown)?;
        Ok(layers)
    }

    fn apply_file(&self, layers: &mut LoadedLayers, path: &Path, max_bytes: u64) -> Result<(), Error> {
        let file_error = |problem| Error::File {
            path: path.to_owned(),
            problem,
        };
        validate_utf8_path(path).map_err(|error| file_error(error.to_string()))?;
        let bytes = read_bounded(path, max_bytes).map_err(|error| file_error(error.to_string()))?;
        let text = std::str::from_utf8(&bytes).map_err(|_| file_error("expected UTF-8".into()))?;
        let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
            // The parser's rendered error may include a line from the input file.
            let problem = error.span().map_or_else(
                || "invalid TOML".into(),
                |span| format!("invalid TOML at byte {}", span.start),
            );
            file_error(problem)
        })?;
        let origin = Source::File(path.to_owned());
        for (name, raw) in table {
            let Some((&name, section)) = self.sections.get_key_value(name.as_str()) else {
                return Err(Error::UnknownKey { key: name, origin });
            };
            if section.repeatable {
                let entries = raw
                    .as_array()
                    .ok_or_else(|| invalid_value(name, origin.clone(), "expected a TOML array of tables"))?;
                for (index, entry) in entries.iter().enumerate() {
                    let table = entry.as_table().ok_or_else(|| {
                        invalid_value(
                            format_args!("{name}[{index}]"),
                            origin.clone(),
                            "expected a TOML table",
                        )
                    })?;
                    section.apply_defaults(&mut layers.values, name, Some(index))?;
                    section.apply_table(&mut layers.values, name, Some(index), table, &origin)?;
                }
                layers.repeatable_lengths.insert(name, entries.len());
            } else {
                let table = raw
                    .as_table()
                    .ok_or_else(|| invalid_value(name, origin.clone(), "expected a TOML section table"))?;
                section.apply_table(&mut layers.values, name, None, table, &origin)?;
            }
        }
        Ok(())
    }

    fn lookup_override(&self, qualified: &str) -> Result<(KeyPath<'static>, &Key), Error> {
        let unknown = || Error::UnknownKey {
            key: qualified.into(),
            origin: Source::Flag,
        };
        let (prefix, name) = qualified.split_once('.').ok_or_else(unknown)?;
        let section_name = prefix.split_once('[').map_or(prefix, |(section, _)| section);
        let (&section_name, section) = self.sections.get_key_value(section_name).ok_or_else(unknown)?;
        if section.repeatable {
            return Err(invalid_value(
                qualified,
                Source::Flag,
                "repeatable sections do not support --set overrides. Edit the TOML array of tables.",
            ));
        }
        if prefix != section_name {
            return Err(unknown());
        }
        let (&name, key) = section.keys.get_key_value(name).ok_or_else(unknown)?;
        Ok((KeyPath::new(section_name, None, name), key))
    }

    fn apply_environment(
        &self,
        values: &mut Layers,
        environment: &Environment<'_>,
    ) -> Result<Vec<String>, Error> {
        let mut names = environment.names();
        names.sort_unstable();
        let mut unknown = Vec::new();
        for name in names {
            let Some(name) = name.to_str() else { continue };
            let canonical = canonical_env_name(name);
            if let Some(&qualified) = self.env_keys.get(canonical.as_ref()) {
                let origin = Source::Environment(name.into());
                let Some(raw) = environment.value(name) else {
                    continue;
                };
                let text = raw
                    .to_str()
                    .ok_or_else(|| invalid_value(qualified, origin.clone(), "expected UTF-8"))?;
                let key = self
                    .sections
                    .get(qualified.section)
                    .and_then(|section| section.keys.get(qualified.name))
                    .ok_or_else(|| Error::UnknownKey {
                        key: qualified.to_string(),
                        origin: origin.clone(),
                    })?;
                let value = key.validate_value(qualified, origin.clone(), key.kind.parse_text(text))?;
                values.insert(qualified, (value, origin));
            } else if self.looks_like_config_key(&canonical) {
                unknown.push(name.into());
            }
        }
        Ok(unknown)
    }

    fn looks_like_config_key(&self, name: &str) -> bool {
        let Some(rest) = name.strip_prefix("CS_") else {
            return false;
        };
        self.sections.keys().any(|section| {
            let prefix = section.to_ascii_uppercase();
            rest.strip_prefix(&prefix)
                .and_then(|suffix| suffix.strip_prefix('_'))
                .is_some_and(|key| {
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
                })
        })
    }

    fn check_secret_environment(&self, values: &Layers, unknown: Vec<String>) -> Result<(), Error> {
        let mut secret_names = BTreeSet::new();
        for (key, (parsed, origin)) in values {
            let ParsedValue::Reference {
                reference: SecretReference::Environment(name),
                ..
            } = parsed
            else {
                continue;
            };
            let name = canonical_env_name(name);
            if self.env_keys.contains_key(name.as_ref()) {
                return Err(invalid_value(
                    *key,
                    origin.clone(),
                    "secret environment variable also maps to a configuration key",
                ));
            }
            secret_names.insert(name);
        }
        for name in unknown {
            if !secret_names.contains(&canonical_env_name(&name)) {
                return Err(Error::UnknownKey {
                    key: name.clone(),
                    origin: Source::Environment(name),
                });
            }
        }
        Ok(())
    }

    /// Writes the registered schema without loading files or resolving secrets.
    pub fn write_schema(&self, out: &mut impl Write) -> Result<(), Error> {
        for (&section_name, section) in &self.sections {
            let array = if section.repeatable { "[]" } else { "" };
            for (&name, key) in &section.keys {
                write!(
                    out,
                    "{section_name}{array}.{name} ({}) default = ",
                    key.kind.name()
                )
                .map_err(Error::Output)?;
                let path = KeyPath::new(section_name, None, name);
                let value = key.validate_value(path, Source::Default, key.kind.parse_text(key.default))?;
                value.write_value(out).map_err(Error::Output)?;
                writeln!(
                    out,
                    " | range/allowed = {} | {}",
                    key.kind.constraint(),
                    key.description
                )
                .map_err(Error::Output)?;
            }
        }
        Ok(())
    }

    /// Handles `config dump [--set section.key=value ...]` or `config schema`.
    /// Arguments start with the subcommand, excluding the executable name.
    /// Returns whether this was a configuration subcommand.
    pub fn handle_command(
        &self,
        args: &[OsString],
        options: LoadOptions<'_>,
        out: &mut impl Write,
    ) -> Result<bool, Error> {
        let [command, rest @ ..] = args else {
            return Ok(false);
        };
        if command != "config" {
            return Ok(false);
        }
        match rest {
            [action, flags @ ..] if action == "dump" => {
                let environment = Environment::Process;
                let layers = self.load_layers(options, &environment, &parse_overrides(flags)?)?;
                layers.write_dump(out, &environment)?;
            }
            [action] if action == "schema" => self.write_schema(out)?,
            _ => {
                return Err(Error::Usage(
                    "expected config dump [--set section.key=value ...] or config schema",
                ));
            }
        }
        Ok(true)
    }
}

impl Section {
    fn apply_defaults(
        &self,
        values: &mut Layers,
        section: &'static str,
        index: Option<usize>,
    ) -> Result<(), Error> {
        for (&name, key) in &self.keys {
            let path = KeyPath::new(section, index, name);
            let parsed = key.validate_value(path, Source::Default, key.kind.parse_text(key.default))?;
            values.insert(path, (parsed, Source::Default));
        }
        Ok(())
    }

    fn apply_table(
        &self,
        values: &mut Layers,
        section: &'static str,
        index: Option<usize>,
        table: &toml::Table,
        origin: &Source,
    ) -> Result<(), Error> {
        for (name, raw) in table {
            let (&name, key) = self
                .keys
                .get_key_value(name.as_str())
                .ok_or_else(|| Error::UnknownKey {
                    key: KeyPath::new(section, index, name).to_string(),
                    origin: origin.clone(),
                })?;
            let path = KeyPath::new(section, index, name);
            let value = key.validate_value(path, origin.clone(), key.kind.parse_toml(raw))?;
            values.insert(path, (value, origin.clone()));
        }
        Ok(())
    }
}

type Layers = BTreeMap<KeyPath<'static>, (ParsedValue, Source)>;
type RepeatableLengths = BTreeMap<&'static str, usize>;

#[derive(Default)]
struct LoadedLayers {
    values: Layers,
    repeatable_lengths: RepeatableLengths,
}

impl LoadedLayers {
    fn write_dump(self, out: &mut impl Write, environment: &Environment<'_>) -> Result<(), Error> {
        let mut entries = Vec::with_capacity(self.values.len());
        for (key, (parsed, origin)) in self.values {
            let parsed = match parsed {
                ParsedValue::Reference {
                    reference,
                    optional: true,
                } => ParsedValue::Reference {
                    reference: reference.relative_to(&origin),
                    optional: true,
                },
                other => ParsedValue::Value(resolve_value(other, environment, key, &origin)?),
            };
            entries.push((key, parsed, origin));
        }
        for (key, value, origin) in entries {
            write_dump_entry(out, key, &origin, |out| value.write_value(out))?;
        }
        write_empty_sections(out, &self.repeatable_lengths)
    }
}

/// Extracts repeatable `--set section.key=value` flags from the supplied arguments.
pub fn parse_overrides(args: &[OsString]) -> Result<Vec<&OsStr>, Error> {
    let mut args = args;
    let mut overrides = Vec::new();
    while let [flag, rest @ ..] = args {
        match rest {
            [assignment, remaining @ ..] if flag == "--set" => {
                overrides.push(assignment.as_os_str());
                args = remaining;
            }
            _ => return Err(Error::Usage("expected flag --set section.key=value")),
        }
    }
    Ok(overrides)
}

/// A configuration that has passed validation for scope `S`.
///
/// ```compile_fail
/// use cs_platform::config::{PlayerSettings, RealmConfig};
/// fn replace_realm(realm: &mut RealmConfig, preferences: PlayerSettings) {
///     *realm = preferences;
/// }
/// ```
#[derive(Debug)]
pub struct Config<S = Program> {
    sections: BTreeMap<&'static str, SectionEntries>,
    repeatable_lengths: RepeatableLengths,
    scope: PhantomData<S>,
}

type SectionEntries = BTreeMap<Option<usize>, BTreeMap<&'static str, Entry>>;

#[derive(Debug)]
pub struct Entry {
    value: Value,
    origin: Source,
}

impl Entry {
    pub fn value(&self) -> &Value {
        &self.value
    }

    pub fn source(&self) -> &Source {
        &self.origin
    }
}

impl<S> Config<S> {
    /// Looks up a key in a single-table section.
    pub fn get(&self, qualified: &str) -> Option<&Entry> {
        let (section, name) = qualified.split_once('.')?;
        self.get_entry(section, None, name)
    }

    /// Returns the number of entries in a registered repeatable section.
    pub fn repeatable_len(&self, section: &str) -> Option<usize> {
        self.repeatable_lengths.get(section).copied()
    }

    /// Looks up a key within a zero-based entry in a repeatable section.
    pub fn get_repeatable(&self, section: &str, index: usize, name: &str) -> Option<&Entry> {
        self.get_entry(section, Some(index), name)
    }

    fn get_entry(&self, section: &str, index: Option<usize>, name: &str) -> Option<&Entry> {
        self.sections.get(section)?.get(&index)?.get(name)
    }

    /// Writes the effective configuration and the winning source of every key.
    pub fn write_dump(&self, out: &mut impl Write) -> Result<(), Error> {
        for (&section, rows) in &self.sections {
            for (&index, row) in rows {
                for (&name, entry) in row {
                    let key = KeyPath::new(section, index, name);
                    write_dump_entry(out, key, &entry.origin, |out| entry.value.write_value(out))?;
                }
            }
        }
        write_empty_sections(out, &self.repeatable_lengths)
    }
}

fn write_dump_entry<W: Write>(
    out: &mut W,
    key: KeyPath<'_>,
    origin: &Source,
    write_value: impl FnOnce(&mut W) -> io::Result<()>,
) -> Result<(), Error> {
    write!(out, "{key} = ").map_err(Error::Output)?;
    write_value(out).map_err(Error::Output)?;
    writeln!(out, " [{origin}]").map_err(Error::Output)
}

fn write_empty_sections(out: &mut impl Write, lengths: &RepeatableLengths) -> Result<(), Error> {
    for (section, &length) in lengths {
        if length == 0 {
            writeln!(out, "{section} = []").map_err(Error::Output)?;
        }
    }
    Ok(())
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn canonical_env_name(name: &str) -> Cow<'_, str> {
    if cfg!(windows) {
        Cow::Owned(name.to_ascii_uppercase())
    } else {
        Cow::Borrowed(name)
    }
}

enum Environment<'a> {
    Process,
    Injected(&'a BTreeMap<OsString, OsString>),
}

impl Environment<'_> {
    fn names(&self) -> Vec<OsString> {
        match self {
            Self::Process => std::env::vars_os().map(|(name, _)| name).collect(),
            Self::Injected(env) => env.keys().cloned().collect(),
        }
    }

    fn value(&self, name: &str) -> Option<OsString> {
        match self {
            Self::Process => std::env::var_os(name),
            Self::Injected(env) if cfg!(windows) => env.iter().find_map(|(key, value)| {
                key.as_encoded_bytes()
                    .eq_ignore_ascii_case(name.as_bytes())
                    .then(|| value.clone())
            }),
            Self::Injected(env) => env.get(OsStr::new(name)).cloned(),
        }
    }
}

impl SecretReference {
    fn relative_to(self, origin: &Source) -> Self {
        match (self, origin) {
            (Self::File(path), Source::File(config)) if path.is_relative() => Self::File(
                config
                    .parent()
                    .map_or_else(|| path.clone(), |parent| parent.join(&path)),
            ),
            (reference, _) => reference,
        }
    }
}

fn resolve_value(
    parsed: ParsedValue,
    environment: &Environment<'_>,
    key: KeyPath<'_>,
    origin: &Source,
) -> Result<Value, Error> {
    match parsed {
        ParsedValue::Value(value) => Ok(value),
        ParsedValue::Reference { reference, .. } => {
            resolve_secret(reference.relative_to(origin), environment, key, origin).map(Value::Secret)
        }
    }
}

fn resolve_secret(
    reference: SecretReference,
    environment: &Environment<'_>,
    key: KeyPath<'_>,
    origin: &Source,
) -> Result<Secret, Error> {
    let err = |problem| invalid_value(key, origin.clone(), problem);
    match reference {
        SecretReference::File(path) => {
            let bytes = read_bounded(&path, DEFAULT_MAX_FILE_BYTES)
                .map_err(|error| err(format!("could not read secret file {path:?}: {error}")))?;
            Ok(Secret::new(SecretReference::File(path), bytes))
        }
        SecretReference::Environment(name) => {
            let raw = environment
                .value(&name)
                .ok_or_else(|| err(format!("secret environment variable {name} is missing")))?;
            let text = raw
                .into_string()
                .map_err(|_| err(format!("secret environment variable {name} must be UTF-8")))?;
            Ok(Secret::new(SecretReference::Environment(name), text.into_bytes()))
        }
    }
}

fn read_bounded(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    let too_large = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes} bytes"),
        )
    };
    if metadata.len() > max_bytes {
        return Err(too_large());
    }
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(too_large());
    }
    Ok(bytes)
}
