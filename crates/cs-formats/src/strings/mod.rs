//! Localized string tables, formatting and player text (STR-002 to STR-031).

use std::{borrow::Borrow, collections::BTreeMap, fmt, str::FromStr};

use crate::table::ids::is_valid_string_id;

pub mod format;
pub mod kinds;
mod language;
pub mod markup;
pub mod player;
mod table;

pub use kinds::ArgKind;
pub use language::{DEFAULT_LANGUAGE, LanguageError, MAX_LANGUAGE_BYTES, language_key};
pub use table::{
    ArgsError, Catalog, CompiledTable, MAX_ARGS, MAX_ENTRIES, MAX_FILE_BYTES, Resolved, TableError,
    asset_path, parse_source, read, validate, write, write_with_limit,
};

/// Package asset format version and CSB header version: STR-005 specifies 1 (spec#60).
pub const FORMAT_VERSION: u32 = 1;

/// A namespaced string identifier (STR-002). Readers validate the spelling.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StringId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid string ID {0:?}: expected nonempty dot-separated segments of lowercase ASCII letters, digits or underscores, at most 128 bytes"
)]
pub struct InvalidStringId(pub String);

impl StringId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for StringId {
    type Err = InvalidStringId;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        if is_valid_string_id(id) {
            Ok(Self(id.to_owned()))
        } else {
            Err(InvalidStringId(id.to_owned()))
        }
    }
}

impl Borrow<str> for StringId {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for StringId {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.as_str())
    }
}

/// An authoring table for one language and namespace (STR-003).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringTable {
    /// BCP 47 language tag in lowercase asset-ID spelling.
    pub language: String,
    pub namespace: String,
    /// Entries in identifier order.
    pub entries: BTreeMap<StringId, String>,
    /// STR-005A: the argument names of the entries that declare them, in declared order (1 to [`MAX_ARGS`]
    /// distinct placeholder names). Every key here must also be in `entries`.
    pub args: BTreeMap<StringId, Vec<String>>,
}

impl StringTable {
    pub fn get(&self, id: &str) -> Option<&str> {
        self.entries.get(id).map(String::as_str)
    }

    /// STR-005A: the argument names `id` declares, if any.
    pub fn args(&self, id: &str) -> Option<&[String]> {
        self.args.get(id).map(Vec::as_slice)
    }
}
