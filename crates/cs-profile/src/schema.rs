//! The profile schema registry (ARCH-040, ARCH-042): every constant, feature switch and binding the engine
//! reads from a profile, with its name, type, range, neutral default and description.
//!
//! [`crate::engine::profile_schema`] registers all engine entries. Callers can also use this
//! registry with custom [`Registrar`] functions.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use crate::engine::c6::profile as c6;
use crate::value::{ProfileValue, ValueProblem, ValueType};

/// Longest entry name, in bytes.
pub const MAX_NAME_LEN: usize = 128;
/// Longest name segment, in bytes.
pub const MAX_SEGMENT_LEN: usize = 64;
/// Longest description, in bytes.
pub const MAX_DESCRIPTION_LEN: usize = 200;
/// First name segments that may not name a value file: they name the manifest and the reserved folders.
pub const RESERVED_GROUPS: &[&str] = &["profile", "rules", "tables"];

/// What an entry is for. The kind is documentation and a type restriction; all kinds load the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntryKind {
    /// A tuning value: speeds, timings, distances, curves.
    Constant,
    /// Turns an engine behaviour on or off, or picks one of several (`bool` or `enum` only).
    Switch,
    /// Ties something to something else: which layout a screen uses, which animation an action plays.
    Binding,
}

impl EntryKind {
    /// The kind's name in dumps and documentation.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            EntryKind::Constant => "constant",
            EntryKind::Switch => "switch",
            EntryKind::Binding => "binding",
        }
    }
}

/// One profile entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// Dotted name, such as `movement.walk_speed`. See [`Entry::file`] for its value file.
    pub name: String,
    /// Constant, switch or binding.
    pub kind: EntryKind,
    /// Type and range.
    pub ty: ValueType,
    /// The neutral default, used when the profile does not set the entry (ARCH-041).
    pub default: ProfileValue,
    /// One line saying what the entry does.
    pub description: String,
}

impl Entry {
    /// An entry of the given kind.
    #[must_use]
    pub fn new(
        kind: EntryKind,
        name: &str,
        ty: ValueType,
        default: impl Into<ProfileValue>,
        description: &str,
    ) -> Self {
        Entry {
            name: name.to_owned(),
            kind,
            ty,
            default: default.into(),
            description: description.to_owned(),
        }
    }

    /// A constant.
    #[must_use]
    pub fn constant(name: &str, ty: ValueType, default: impl Into<ProfileValue>, description: &str) -> Self {
        Entry::new(EntryKind::Constant, name, ty, default, description)
    }

    /// A feature switch (`bool` or `enum`).
    #[must_use]
    pub fn switch(name: &str, ty: ValueType, default: impl Into<ProfileValue>, description: &str) -> Self {
        Entry::new(EntryKind::Switch, name, ty, default, description)
    }

    /// A binding.
    #[must_use]
    pub fn binding(name: &str, ty: ValueType, default: impl Into<ProfileValue>, description: &str) -> Self {
        Entry::new(EntryKind::Binding, name, ty, default, description)
    }

    /// The value-file group: the first name segment, except that ISV-150 groups its entries in `items`.
    #[must_use]
    pub fn group(&self) -> &str {
        if crate::engine::item_server::value_in_items_file(&self.name) {
            return "items";
        }
        if matches!(self.name.as_str(), "familiars.slot" | "familiars.loot_supply") {
            return "companions";
        }
        if matches!(
            self.name.split('.').next(),
            Some("familiars" | "guards" | "companions")
        ) {
            return crate::engine::companion_profile::WORLD_GROUP;
        }
        if self.name.starts_with("fam.") {
            return crate::engine::familiar_profile::GROUP;
        }
        crate::engine::merchant_profile::group(&self.name)
            .or_else(|| crate::engine::c6_client::profile::group(&self.name))
            .or_else(|| crate::engine::helper_server::group(&self.name))
            .or_else(|| c6::group(&self.name))
            .unwrap_or_else(|| self.name.split('.').next().unwrap_or(""))
    }

    /// The canonical asset ID for this entry.
    pub fn file(&self) -> String {
        if crate::engine::items_ui::contains_key(&self.name) {
            crate::engine::items_ui::FILE.to_owned()
        } else if crate::engine::skills_ui::contains_key(&self.name) {
            crate::engine::skills_ui::FILE.to_owned()
        } else if let Some(file) = c6::split_file(&self.name) {
            file.to_owned()
        } else {
            value_file(self.group())
        }
    }
}

/// Why an entry could not be registered.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum RegisterError {
    /// The name is not dotted lowercase segments.
    #[error(
        "invalid profile entry name `{0}`: expected two or more `.`-separated segments of `[a-z][a-z0-9_]*`, \
         at most {MAX_NAME_LEN} bytes"
    )]
    InvalidName(String),
    /// The first segment names the manifest or a reserved folder.
    #[error("profile entry `{name}`: the first segment `{group}` is reserved")]
    ReservedGroup {
        /// The entry.
        name: String,
        /// The reserved segment.
        group: String,
    },
    /// Registered twice.
    #[error("profile entry `{0}` is registered twice")]
    Duplicate(String),
    /// One name is a prefix of another, so it would be both a value and a table in its file.
    #[error("profile entry `{entry}` conflicts with `{other}`: a name cannot also be a group of names")]
    PrefixConflict {
        /// The entry being registered.
        entry: String,
        /// The existing entry.
        other: String,
    },
    /// The type definition is invalid.
    #[error("profile entry `{name}`: invalid type: {message}")]
    InvalidType {
        /// The entry.
        name: String,
        /// What is wrong.
        message: String,
    },
    /// A switch that is not `bool` or `enum`.
    #[error("profile entry `{0}`: a switch must be a bool or an enum")]
    SwitchType(String),
    /// The default does not fit the type.
    #[error("profile entry `{name}`: invalid default: {problem}")]
    InvalidDefault {
        /// The entry.
        name: String,
        /// What is wrong.
        problem: ValueProblem,
    },
    /// The description is empty, longer than one line, or too long.
    #[error(
        "profile entry `{0}`: the description must be one non-empty line of at most {MAX_DESCRIPTION_LEN} bytes"
    )]
    InvalidDescription(String),
}

/// A function an engine crate exports to register its profile entries.
pub type Registrar = fn(&mut ProfileSchema) -> Result<(), RegisterError>;

/// Primary asset path for a scalar profile group. Use [`Entry::file`] for a specific key's path.
pub fn value_file(group: &str) -> String {
    if let Some((_, file)) = crate::engine::c6_client::profile::FILES
        .iter()
        .chain(crate::engine::merchant_profile::FILES)
        .chain(crate::engine::familiar_profile::FILES)
        .chain(crate::engine::helper_server::FILES)
        .find(|(name, _)| *name == group)
    {
        (*file).to_owned()
    } else if group == c6::QUESTS_PARTY_GROUP {
        c6::QUESTS_PARTY_WORLD_FILE.to_owned()
    } else if group == "companions" {
        crate::engine::companion_profile::SHARED_FILE.to_owned()
    } else if group == crate::engine::companion_profile::WORLD_GROUP {
        crate::engine::companion_profile::WORLD_FILE.to_owned()
    } else if group == "entities" {
        crate::engine::entities::FILE.to_owned()
    } else {
        format!("profile/{group}.toml")
    }
}

/// Whether `name` is a valid entry name (two or more segments of `[a-z][a-z0-9_]*`).
#[must_use]
pub fn is_valid_entry_name(name: &str) -> bool {
    name.len() <= MAX_NAME_LEN && name.split('.').count() >= 2 && name.split('.').all(is_valid_segment)
}

/// Whether `segment` is a valid name segment, `[a-z][a-z0-9_]*`, at most [`MAX_SEGMENT_LEN`] bytes. Value
/// files use the same rule for the keys they may contain.
#[must_use]
pub fn is_valid_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && segment.len() <= MAX_SEGMENT_LEN
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The registry of every profile entry the engine reads (ARCH-040).
#[derive(Debug, Clone, Default)]
pub struct ProfileSchema {
    entries: BTreeMap<String, Entry>,
    /// Value-file groups and proper prefixes of entry names.
    groups: BTreeSet<String>,
}

impl ProfileSchema {
    /// An empty schema.
    #[must_use]
    pub fn new() -> Self {
        ProfileSchema::default()
    }

    /// A schema with the entries of every registrar, called in order.
    ///
    /// # Errors
    /// The first registration error.
    pub fn from_registrars(registrars: &[Registrar]) -> Result<Self, RegisterError> {
        let mut schema = ProfileSchema::new();
        for r in registrars {
            r(&mut schema)?;
        }
        Ok(schema)
    }

    /// Registers an entry after checking its name, type, default and description.
    ///
    /// # Errors
    /// See [`RegisterError`].
    pub fn register(&mut self, mut entry: Entry) -> Result<(), RegisterError> {
        let name = entry.name.clone();
        if !is_valid_entry_name(&name) {
            return Err(RegisterError::InvalidName(name));
        }
        let group = entry.group().to_owned();
        if RESERVED_GROUPS.contains(&group.as_str()) {
            return Err(RegisterError::ReservedGroup { name, group });
        }
        if self.entries.contains_key(&name) {
            return Err(RegisterError::Duplicate(name));
        }
        if self.groups.contains(&name) {
            let prefix = format!("{name}.");
            let other = self
                .entries
                .range(prefix.clone()..)
                .next()
                .map(|(k, _)| k.clone())
                .unwrap_or_default();
            return Err(RegisterError::PrefixConflict { entry: name, other });
        }
        for prefix in prefixes(&name) {
            if self.entries.contains_key(prefix) {
                return Err(RegisterError::PrefixConflict {
                    entry: name.clone(),
                    other: prefix.to_owned(),
                });
            }
        }
        entry
            .ty
            .check_definition()
            .map_err(|message| RegisterError::InvalidType {
                name: name.clone(),
                message,
            })?;
        if entry.kind == EntryKind::Switch && !matches!(entry.ty, ValueType::Bool | ValueType::Enum { .. }) {
            return Err(RegisterError::SwitchType(name));
        }
        entry.default = entry
            .ty
            .accept(entry.default)
            .map_err(|problem| RegisterError::InvalidDefault {
                name: name.clone(),
                problem,
            })?;
        let d = &entry.description;
        if d.trim().is_empty() || d.len() > MAX_DESCRIPTION_LEN || d.chars().any(char::is_control) {
            return Err(RegisterError::InvalidDescription(name));
        }
        for prefix in prefixes(&name) {
            self.groups.insert(prefix.to_owned());
        }
        self.groups.insert(group);
        self.entries.insert(name, entry);
        Ok(())
    }

    /// The entry with this name.
    #[must_use]
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.get(crate::engine::item_server::canonical_key(name))
    }

    /// Every entry, sorted by name.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &Entry> + '_ {
        self.entries.values()
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no entries are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Whether `name` is a group: a proper prefix of at least one entry name (`movement`, `camera.follow`).
    #[must_use]
    pub fn is_group(&self, name: &str) -> bool {
        self.groups.contains(name)
    }

    /// The value-file groups, sorted.
    pub fn file_groups(&self) -> impl Iterator<Item = &str> + '_ {
        self.entries
            .values()
            .map(Entry::group)
            .collect::<BTreeSet<_>>()
            .into_iter()
    }

    /// Every entry as a Markdown table, sorted by name, for documentation: name, kind, type and range,
    /// default (in value-file syntax), and description.
    #[must_use]
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "| Name | File | Kind | Type | Default | Description |");
        let _ = writeln!(out, "|---|---|---|---|---|---|");
        for e in self.entries.values() {
            let _ = writeln!(
                out,
                "| `{}` | `{}` | {} | {} | `{}` | {} |",
                e.name,
                e.file(),
                e.kind.name(),
                escape_cell(&e.ty.to_string()),
                escape_cell(&e.default.to_string()),
                escape_cell(&e.description)
            );
        }
        out
    }
}

impl fmt::Display for ProfileSchema {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.dump())
    }
}

fn escape_cell(s: &str) -> String {
    s.replace('|', "\\|")
}

/// The proper prefixes of a dotted name: `a`, `a.b` for `a.b.c`.
fn prefixes(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices('.').filter_map(move |(i, _)| name.get(..i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(name: &str) -> Entry {
        Entry::constant(name, ValueType::Bool, false, "A test entry.")
    }

    #[test]
    fn names() {
        let mut s = ProfileSchema::new();
        for bad in [
            "a", "", "a.", ".a", "A.b", "a.B", "a..b", "1a.b", "a.1b", "a.b-c", "_a.b",
        ] {
            assert!(
                matches!(s.register(b(bad)), Err(RegisterError::InvalidName(_))),
                "{bad}"
            );
        }
        assert!(s.register(b(&format!("a.{}", "x".repeat(65)))).is_err());
        for reserved in ["profile.x", "rules.x", "tables.x"] {
            assert!(matches!(
                s.register(b(reserved)),
                Err(RegisterError::ReservedGroup { .. })
            ));
        }
        s.register(b("a.b.c")).unwrap();
        assert!(matches!(s.register(b("a.b.c")), Err(RegisterError::Duplicate(_))));
        assert!(matches!(
            s.register(b("a.b")),
            Err(RegisterError::PrefixConflict { .. })
        ));
        assert!(matches!(
            s.register(b("a.b.c.d")),
            Err(RegisterError::PrefixConflict { .. })
        ));
        s.register(b("a.b.d")).unwrap();
        s.register(b("a.bc")).unwrap();
        assert!(s.is_group("a") && s.is_group("a.b") && !s.is_group("a.bc"));
        assert_eq!(s.file_groups().collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn entry_checks() {
        let mut s = ProfileSchema::new();
        let r = s.register(Entry::switch("x.mode", ValueType::int(0, 1), 0, "Mode."));
        assert!(matches!(r, Err(RegisterError::SwitchType(_))));
        let r = s.register(Entry::constant("x.n", ValueType::int(0, 1), 2, "N."));
        assert!(matches!(r, Err(RegisterError::InvalidDefault { .. })));
        let r = s.register(Entry::constant("x.n", ValueType::int(0, 1), 1, ""));
        assert!(matches!(r, Err(RegisterError::InvalidDescription(_))));
        let r = s.register(Entry::constant("x.n", ValueType::int(0, 1), 1, "two\nlines"));
        assert!(matches!(r, Err(RegisterError::InvalidDescription(_))));
        let r = s.register(Entry::constant("x.n", ValueType::int(2, 1), 1, "N."));
        assert!(matches!(r, Err(RegisterError::InvalidType { .. })));
        // Integer defaults of float entries become floats.
        s.register(Entry::constant("x.f", ValueType::float(0.0, 2.0), 1, "F."))
            .unwrap();
        assert_eq!(s.entry("x.f").unwrap().default, ProfileValue::Float(1.0));
    }
}
