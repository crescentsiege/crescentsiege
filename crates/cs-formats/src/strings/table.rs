use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    ops::Range,
    str,
    sync::{Mutex, PoisonError},
};

use super::{
    InvalidStringId, LanguageError, StringId, StringTable, format::is_placeholder_name, language_key,
};
use crate::{
    csb::{self, Csb, Writer},
    table::ids::is_valid_string_id,
};

const KIND: u8 = b'S';
const VERSION: u16 = 1;
const HEAD: csb::Tag = *b"HEAD";
const KEYS: csb::Tag = *b"KEYS";
const TEXT: csb::Tag = *b"TEXT";
const ARGS: csb::Tag = *b"ARGS";
const MAX_NAMESPACE_BYTES: usize = 64;
const MAX_TEXT_BYTES: usize = 65_535;

pub const MAX_ENTRIES: u32 = 1_048_576;
/// STR-005A: a key declares at most this many arguments.
pub const MAX_ARGS: usize = 8;
pub const MAX_FILE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TableError {
    #[error(transparent)]
    Language(#[from] LanguageError),
    #[error("language {0:?} must use lowercase asset-ID spelling")]
    LanguageCase(String),
    #[error(
        "invalid string namespace {0:?}: expected 1 to {MAX_NAMESPACE_BYTES} lowercase ASCII letters, digits or underscores"
    )]
    Namespace(String),
    #[error(transparent)]
    Id(#[from] InvalidStringId),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error(transparent)]
    Container(#[from] csb::Error),
    #[error("unsupported CSBS version {0}")]
    Version(u16),
    #[error("CSBS sections must be HEAD, KEYS, TEXT and an optional ARGS, in that order with zero padding")]
    Sections,
    #[error("CSSTR file exceeds the limit of {0} bytes")]
    Size(usize),
    #[error("CSSTR table exceeds {MAX_ENTRIES} entries")]
    Count,
    #[error("string {0:?} was defined more than once")]
    Duplicate(StringId),
    #[error("string {0:?}: expected text")]
    Type(String),
    #[error("string ID {id:?} must start with {namespace:?} followed by a dot")]
    NamespaceMismatch { id: String, namespace: String },
    #[error("string {0:?}: text must be at most {MAX_TEXT_BYTES} bytes and contain no NUL")]
    Text(String),
    #[error("string asset {actual:?} does not match its language and namespace, expected {expected}")]
    Path { actual: String, expected: String },
    #[error("string {id:?}: invalid argument declaration: {reason}")]
    Args { id: String, reason: ArgsError },
}

/// Why a key's argument declaration (STR-005A) is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ArgsError {
    #[error("a declaration is a table of exactly `text` (a string) and `args` (a list of names)")]
    Shape,
    #[error("`args` must list 1 to {MAX_ARGS} names, found {0}")]
    Count(usize),
    #[error(
        "{0:?} is not a placeholder name: an ASCII letter or underscore, then letters, digits, underscores and \
         single dots, at most {MAX_TEXT_BYTES} bytes"
    )]
    Name(String),
    #[error("{0:?} is declared more than once")]
    Duplicate(String),
    #[error("the table has no text for this string")]
    Undefined,
}

fn args_error(id: &str, reason: ArgsError) -> TableError {
    TableError::Args {
        id: id.to_owned(),
        reason,
    }
}

/// STR-005A: 1 to [`MAX_ARGS`] distinct placeholder names (the formatter's rule, STR-010).
fn check_args<S: AsRef<str>>(id: &str, names: &[S]) -> Result<(), TableError> {
    if !(1..=MAX_ARGS).contains(&names.len()) {
        return Err(args_error(id, ArgsError::Count(names.len())));
    }
    for (i, name) in names.iter().enumerate() {
        let name = name.as_ref();
        if name.len() > MAX_TEXT_BYTES || !is_placeholder_name(name) {
            return Err(args_error(id, ArgsError::Name(name.to_owned())));
        }
        if names.iter().take(i).any(|earlier| earlier.as_ref() == name) {
            return Err(args_error(id, ArgsError::Duplicate(name.to_owned())));
        }
    }
    Ok(())
}

fn check_identity(language: &str, namespace: &str) -> Result<(), TableError> {
    if language_key(language)? != language {
        return Err(TableError::LanguageCase(language.to_owned()));
    }
    if !(1..=MAX_NAMESPACE_BYTES).contains(&namespace.len())
        || !namespace
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    {
        return Err(TableError::Namespace(namespace.to_owned()));
    }
    Ok(())
}

/// The asset path for a language and namespace in their canonical spelling.
pub fn asset_path(language: &str, namespace: &str) -> Result<String, TableError> {
    check_identity(language, namespace)?;
    Ok(format!("strings/{language}/{namespace}.csstr"))
}

/// Read one authoring file. TOML key paths are joined with dots to form full IDs.
pub fn parse_source(language: &str, namespace: &str, bytes: &[u8]) -> Result<StringTable, TableError> {
    check_identity(language, namespace)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(TableError::Size(MAX_FILE_BYTES));
    }
    let input: toml::Table = toml::from_slice(bytes)?;
    let mut table = StringTable {
        language: language.to_owned(),
        namespace: namespace.to_owned(),
        entries: BTreeMap::new(),
        args: BTreeMap::new(),
    };
    collect_source("", namespace, input, &mut table)?;
    Ok(table)
}

/// STR-005A: a table holding an `args` list is one entry with declared arguments, not a namespace of IDs.
fn is_declaration(table: &toml::Table) -> bool {
    table.get("args").is_some_and(toml::Value::is_array)
}

fn declaration(id: &str, mut table: toml::Table) -> Result<(String, Vec<String>), TableError> {
    let shape = || args_error(id, ArgsError::Shape);
    let (Some(toml::Value::String(text)), Some(toml::Value::Array(list))) =
        (table.remove("text"), table.remove("args"))
    else {
        return Err(shape());
    };
    if !table.is_empty() {
        return Err(shape());
    }
    let names = list
        .into_iter()
        .map(|name| match name {
            toml::Value::String(name) => Ok(name),
            _ => Err(shape()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    check_args(id, &names)?;
    Ok((text, names))
}

fn collect_source(
    prefix: &str,
    namespace: &str,
    input: toml::Table,
    table: &mut StringTable,
) -> Result<(), TableError> {
    for (key, value) in input {
        // Validate the component separately so an empty key cannot alias its parent.
        let part: StringId = key.parse()?;
        let id = if prefix.is_empty() {
            part
        } else {
            format!("{prefix}.{part}").parse()?
        };
        let (text, args) = match value {
            toml::Value::Table(children) if is_declaration(&children) => {
                let (text, args) = declaration(id.as_str(), children)?;
                (text, Some(args))
            }
            toml::Value::Table(children) => {
                collect_source(id.as_str(), namespace, children, table)?;
                continue;
            }
            toml::Value::String(text) => (text, None),
            _ => return Err(TableError::Type(id.0)),
        };
        check_entry(namespace, id.as_str(), &text)?;
        if table.entries.len() == MAX_ENTRIES as usize {
            return Err(TableError::Count);
        }
        match table.entries.entry(id) {
            Entry::Vacant(entry) => {
                if let Some(args) = args {
                    table.args.insert(entry.key().clone(), args);
                }
                entry.insert(text);
            }
            Entry::Occupied(entry) => return Err(TableError::Duplicate(entry.key().clone())),
        }
    }
    Ok(())
}

fn check_entry(namespace: &str, id: &str, text: &str) -> Result<(), TableError> {
    if !is_valid_string_id(id) {
        return Err(InvalidStringId(id.to_owned()).into());
    }
    if !id.split_once('.').is_some_and(|(prefix, _)| prefix == namespace) {
        return Err(TableError::NamespaceMismatch {
            id: id.to_owned(),
            namespace: namespace.to_owned(),
        });
    }
    if text.len() > MAX_TEXT_BYTES || text.as_bytes().contains(&0) {
        return Err(TableError::Text(id.to_owned()));
    }
    Ok(())
}

fn offsets_len(count: usize) -> usize {
    (count + 1) * size_of::<u32>()
}

/// Write a deterministic CSBS asset (STR-005, PKG-102).
pub fn write(table: &StringTable) -> Result<Vec<u8>, TableError> {
    write_with_limit(table, MAX_FILE_BYTES)
}

/// Apply a package's size limit before allocating the output sections.
pub fn write_with_limit(table: &StringTable, max_bytes: usize) -> Result<Vec<u8>, TableError> {
    let max_bytes = max_bytes.min(MAX_FILE_BYTES);
    check_identity(&table.language, &table.namespace)?;
    let count = table.entries.len();
    if count > MAX_ENTRIES as usize {
        return Err(TableError::Count);
    }
    let mut head = Writer::section();
    head.u32(count as u32)
        .u32(0)
        .str(&table.language)
        .str(&table.namespace);
    for (id, names) in &table.args {
        if !table.entries.contains_key(id) {
            return Err(args_error(id.as_str(), ArgsError::Undefined));
        }
        check_args(id.as_str(), names)?;
    }
    // STR-005A: ARGS is written only when a key declares; per key, a u8 count (0: none) then that many names.
    let declared = !table.args.is_empty();
    let mut keys_len = offsets_len(count);
    let mut text_len = keys_len;
    let mut args_len = if declared { count } else { 0 };
    let header_len = section_table_end(3 + usize::from(declared)).next_multiple_of(csb::ALIGN)
        + head.len().next_multiple_of(csb::ALIGN);
    for (id, text) in &table.entries {
        check_entry(&table.namespace, id.as_str(), text)?;
        keys_len += id.as_str().len();
        text_len += text.len();
        args_len += table
            .args
            .get(id)
            .map_or(0, |names| names.iter().map(|name| 2 + name.len()).sum());
        if header_len + keys_len + text_len + args_len > max_bytes {
            return Err(TableError::Size(max_bytes));
        }
    }
    if header_len
        + keys_len.next_multiple_of(csb::ALIGN)
        + text_len.next_multiple_of(csb::ALIGN)
        + args_len.next_multiple_of(csb::ALIGN)
        > max_bytes
    {
        return Err(TableError::Size(max_bytes));
    }
    let mut writer = Writer::new(KIND, VERSION)
        .push(HEAD, head.finish())
        .push(
            KEYS,
            write_section(table.entries.keys().map(StringId::as_str), keys_len),
        )
        .push(
            TEXT,
            write_section(table.entries.values().map(String::as_str), text_len),
        );
    if declared {
        let mut args = Writer::section();
        for id in table.entries.keys() {
            let names = table.args.get(id).map_or(&[][..], Vec::as_slice);
            args.u8(names.len() as u8);
            for name in names {
                args.str(name);
            }
        }
        writer = writer.push(ARGS, args.finish());
    }
    Ok(writer.finish())
}

fn section_table_end(sections: usize) -> usize {
    csb::HEADER_LEN + sections * csb::ENTRY_LEN
}

fn write_section<'a>(values: impl Iterator<Item = &'a str> + Clone, len: usize) -> Vec<u8> {
    let mut section = Vec::with_capacity(len);
    let mut offset = 0u32;
    section.extend_from_slice(&offset.to_le_bytes());
    for value in values.clone() {
        offset += value.len() as u32;
        section.extend_from_slice(&offset.to_le_bytes());
    }
    for value in values {
        section.extend_from_slice(value.as_bytes());
    }
    section
}

/// A validated compiled table backed by its original bytes. No lookup index is built.
#[derive(Debug)]
pub struct CompiledTable<'a> {
    bytes: Cow<'a, [u8]>,
    language: String,
    namespace: String,
    count: usize,
    keys: Range<usize>,
    text: Range<usize>,
    /// The `ARGS` section, empty when the file has none (STR-005A).
    args: Range<usize>,
    /// For each key that declares arguments, in key order: its index and the offset of its record in `ARGS`.
    declared: Vec<(u32, u32)>,
}

impl CompiledTable<'_> {
    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn get(&self, id: &str) -> Option<&str> {
        self.section(&self.text)?.get(self.index(id)?)
    }

    /// STR-005A: the argument names `id` declares, in order. `None` when the key is absent or declares none; its
    /// positional arguments then bind by first appearance.
    pub fn args(&self, id: &str) -> Option<Vec<&str>> {
        let index = u32::try_from(self.index(id)?).ok()?;
        let at = self.declared.binary_search_by_key(&index, |&(key, _)| key).ok()?;
        let start = self.args.start + *self.declared.get(at).map(|(_, offset)| offset)? as usize;
        let mut record = csb::Reader::new(ARGS, self.bytes.as_ref().get(start..self.args.end)?);
        let count = record.u8().ok()?;
        (0..count).map(|_| record.str().ok()).collect()
    }

    fn index(&self, id: &str) -> Option<usize> {
        let keys = self.section(&self.keys)?;
        let mut low = 0;
        let mut high = self.count;
        while low < high {
            let middle = low + (high - low) / 2;
            match keys.get(middle)?.cmp(id) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Some(middle),
            }
        }
        None
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        let keys = self.section(&self.keys);
        let text = self.section(&self.text);
        (0..self.count).filter_map(move |i| Some((keys?.get(i)?, text?.get(i)?)))
    }

    fn section(&self, range: &Range<usize>) -> Option<PackedStrings<'_>> {
        PackedStrings::new(self.bytes.as_ref().get(range.clone())?, self.count)
    }
}

#[derive(Clone, Copy)]
struct PackedStrings<'a> {
    offsets: &'a [[u8; 4]],
    data: &'a [u8],
}

impl<'a> PackedStrings<'a> {
    fn new(section: &'a [u8], count: usize) -> Option<Self> {
        let (offsets, data) = section.split_at_checked(offsets_len(count))?;
        Some(Self {
            offsets: offsets.as_chunks().0,
            data,
        })
    }

    fn offset(self, i: usize) -> Option<usize> {
        Some(u32::from_le_bytes(*self.offsets.get(i)?) as usize)
    }

    fn get(self, i: usize) -> Option<&'a str> {
        str::from_utf8(self.data.get(self.offset(i)?..self.offset(i + 1)?)?).ok()
    }

    fn checked(section: &'a [u8], count: usize, tag: csb::Tag) -> Result<Self, TableError> {
        let error = |message| csb::Reader::new(tag, section).error(message);
        let packed = Self::new(section, count).ok_or_else(|| error("truncated offsets"))?;
        if packed.offset(0) != Some(0) || packed.offset(count) != Some(packed.data.len()) {
            return Err(error("offsets must span exactly the bytes following them").into());
        }
        Ok(packed)
    }

    fn checked_value(self, i: usize, tag: csb::Tag) -> Result<&'a str, TableError> {
        self.get(i).ok_or_else(|| {
            csb::Reader::new(tag, self.data)
                .error(format!("entry {i} has invalid offsets or UTF-8"))
                .into()
        })
    }
}

/// Validate the compiled asset against its logical path and return the lowercase language.
pub fn validate(bytes: &[u8], path: &str) -> Result<String, TableError> {
    Ok(read(bytes, path)?.language)
}

/// Check the entire asset, including its path, before exposing lookups.
pub fn read<'a>(bytes: impl Into<Cow<'a, [u8]>>, path: &str) -> Result<CompiledTable<'a>, TableError> {
    let bytes = bytes.into();
    let data = bytes.as_ref();
    if data.len() > MAX_FILE_BYTES {
        return Err(TableError::Size(MAX_FILE_BYTES));
    }
    let file = Csb::parse(data, KIND)?;
    if file.version() != VERSION {
        return Err(TableError::Version(file.version()));
    }
    let (head, keys_bytes, text_bytes, args_bytes) = {
        let mut sections = file.sections();
        match [(); 5].map(|()| sections.next()) {
            [
                Some((HEAD, head)),
                Some((KEYS, keys)),
                Some((TEXT, text)),
                None,
                _,
            ] => (head, keys, text, None),
            [
                Some((HEAD, head)),
                Some((KEYS, keys)),
                Some((TEXT, text)),
                Some((ARGS, args)),
                None,
            ] => (head, keys, text, Some(args)),
            _ => return Err(TableError::Sections),
        }
    };
    let start_of = |section: &[u8]| section.as_ptr().addr() - data.as_ptr().addr();
    let mut end = section_table_end(3 + usize::from(args_bytes.is_some()));
    for section in [head, keys_bytes, text_bytes].into_iter().chain(args_bytes) {
        let start = start_of(section);
        if !data.get(end..start).is_some_and(zero_padding) {
            return Err(TableError::Sections);
        }
        end = start + section.len();
    }
    if !data.get(end..).is_some_and(zero_padding) {
        return Err(TableError::Sections);
    }

    let mut head = csb::Reader::new(HEAD, head);
    let count = head.u32()?;
    if count > MAX_ENTRIES {
        return Err(TableError::Count);
    }
    let count = count as usize;
    head.zeros(4)?;
    let language = head.str()?;
    let namespace = head.str()?;
    head.finish()?;
    let expected = asset_path(language, namespace)?;
    if path != expected {
        return Err(TableError::Path {
            actual: path.to_owned(),
            expected,
        });
    }

    let keys = PackedStrings::checked(keys_bytes, count, KEYS)?;
    let text = PackedStrings::checked(text_bytes, count, TEXT)?;
    let mut previous = "";
    for i in 0..count {
        let id = keys.checked_value(i, KEYS)?;
        let value = text.checked_value(i, TEXT)?;
        check_entry(namespace, id, value)?;
        if id <= previous {
            return Err(csb::Reader::new(KEYS, keys_bytes)
                .error(format!("duplicate or unsorted ID {id:?}"))
                .into());
        }
        previous = id;
    }
    let declared = match args_bytes {
        Some(section) => read_args(section, keys, count)?,
        None => Vec::new(),
    };

    let range = |section: &[u8]| {
        let start = start_of(section);
        start..start + section.len()
    };
    Ok(CompiledTable {
        language: language.to_owned(),
        namespace: namespace.to_owned(),
        count,
        keys: range(keys_bytes),
        text: range(text_bytes),
        args: args_bytes.map_or(0..0, range),
        declared,
        bytes,
    })
}

/// STR-005A: check every `ARGS` record, one per key, and index the keys that declare.
fn read_args(section: &[u8], keys: PackedStrings<'_>, count: usize) -> Result<Vec<(u32, u32)>, TableError> {
    let mut reader = csb::Reader::new(ARGS, section);
    let mut declared = Vec::new();
    let mut names = Vec::with_capacity(MAX_ARGS);
    for i in 0..count {
        let start = reader.position();
        let declares = usize::from(reader.u8()?);
        if declares == 0 {
            continue;
        }
        let id = keys.checked_value(i, KEYS)?;
        if declares > MAX_ARGS {
            return Err(args_error(id, ArgsError::Count(declares)));
        }
        names.clear();
        for _ in 0..declares {
            names.push(reader.str()?);
        }
        check_args(id, &names)?;
        declared.push((i as u32, start as u32));
    }
    if declared.is_empty() {
        return Err(reader
            .error("declares no arguments; a file without declarations has no ARGS")
            .into());
    }
    reader.finish()?;
    Ok(declared)
}

fn zero_padding(bytes: &[u8]) -> bool {
    bytes.len() < csb::ALIGN && bytes.iter().all(|&byte| byte == 0)
}

/// Release-local string lookup, with each fallback logged once per ID across all selected languages.
#[derive(Debug)]
pub struct Catalog {
    default_language: String,
    tables: BTreeMap<String, BTreeMap<String, CompiledTable<'static>>>,
    logged: Mutex<BTreeSet<String>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Resolved<'a> {
    /// Use this language for the template's plural rules, including on fallback.
    pub language: &'a str,
    pub text: Cow<'a, str>,
}

impl Catalog {
    pub fn new(default_language: &str) -> Result<Self, LanguageError> {
        Ok(Self {
            default_language: language_key(default_language)?,
            tables: BTreeMap::new(),
            logged: Mutex::default(),
        })
    }

    /// Install one namespace, returning the previous table on a reload.
    pub fn insert(
        &mut self,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<Option<CompiledTable<'static>>, TableError> {
        let table = read(bytes, path)?;
        Ok(self
            .tables
            .entry(table.language.clone())
            .or_default()
            .insert(table.namespace.clone(), table))
    }

    pub fn languages(&self) -> impl Iterator<Item = &str> {
        self.tables.keys().map(String::as_str)
    }

    /// True when no strings asset is loaded, in any language.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// LAY-002 (Q-1564): a layout's text for a string ID. With any strings loaded this is `resolve`, so an ID that
    /// does not resolve shows `[the.id]` and is logged once by STR-004. With no strings loaded at all a control
    /// shows nothing (`None`) and nothing is logged.
    pub fn layout_text(&self, requested: &str, id: &str) -> Option<Cow<'_, str>> {
        (!self.is_empty()).then(|| self.resolve(requested, id).text)
    }

    /// Look up a string in one canonical language without going through fallback.
    pub fn get(&self, language: &str, id: &str) -> Option<Resolved<'_>> {
        let (namespace, _) = id.split_once('.')?;
        let table = self.tables.get(language)?.get(namespace)?;
        Some(Resolved {
            language: table.language(),
            text: Cow::Borrowed(table.get(id)?),
        })
    }

    /// STR-012: a message placeholder value. A value starting with `@` is a string ID, shown in `requested` (then the
    /// default language); an unknown ID shows without the `@`. A leading `@@` stands for a literal `@`. Any other
    /// value is plain text.
    pub fn argument<'s>(&'s self, requested: &str, value: &'s str) -> &'s str {
        let Some(id) = value.strip_prefix('@') else {
            return value;
        };
        if id.starts_with('@') {
            return id;
        }
        let lookup = |language: &str| {
            let (namespace, _) = id.split_once('.')?;
            self.tables.get(language)?.get(namespace)?.get(id)
        };
        lookup(&requested.to_ascii_lowercase())
            .or_else(|| lookup(&self.default_language))
            .unwrap_or(id)
    }

    /// STR-005A (Q-1723): the argument names `id` declares, for binding a message's positional arguments in any
    /// language. A declaration belongs to the key, so this is the default language's; a translation's table is
    /// not consulted. `None`: the default language does not declare the key, and arguments bind by first
    /// appearance.
    pub fn args(&self, id: &str) -> Option<Vec<&str>> {
        let (namespace, _) = id.split_once('.')?;
        self.tables.get(&self.default_language)?.get(namespace)?.args(id)
    }

    fn language<'s>(&'s self, requested: &'s str) -> Cow<'s, str> {
        if requested.is_empty() {
            Cow::Borrowed(self.default_language.as_str())
        } else if requested.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(requested.to_ascii_lowercase())
        } else {
            Cow::Borrowed(requested)
        }
    }

    pub fn resolve(&self, requested: &str, id: &str) -> Resolved<'_> {
        let requested = self.language(requested);
        if let Some(resolved) = self.get(&requested, id) {
            return resolved;
        }
        let fallback = self.get(&self.default_language, id);
        let first = self
            .logged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.to_owned());
        if first {
            let found = fallback.is_some();
            tracing::warn!(id, requested = %requested, default_language = %self.default_language, found, "string lookup fell back");
        }
        fallback.unwrap_or_else(|| Resolved {
            language: &self.default_language,
            text: Cow::Owned(format!("[{id}]")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = "strings/en/ui.csstr";
    const SAMPLE: &[u8] = include_bytes!("../../fuzz/corpus/strings_read/ui.csstr");

    #[test]
    fn t_str_01_fallback_is_logged_once_per_id() {
        let mut catalog = Catalog::new("en").unwrap();
        for (language, source) in [
            ("en", "ui.ok = 'OK'\nui.cancel = 'Cancel'\nui.empty = ''"),
            ("ko", "[ui]\nok = '확인'\nempty = ''"),
        ] {
            let path = asset_path(language, "ui").unwrap();
            let table = parse_source(language, "ui", source.as_bytes()).unwrap();
            catalog.insert(&path, write(&table).unwrap()).unwrap();
        }
        assert_eq!(catalog.resolve("KO", "ui.ok").text, "확인");
        assert_eq!(catalog.resolve("ko", "ui.empty").text, "");
        assert_eq!(catalog.resolve("ko", "ui.cancel").text, "Cancel");
        assert_eq!(catalog.resolve("ko", "ui.cancel").language, "en");
        assert_eq!(catalog.resolve("ko", "ui.absent").text, "[ui.absent]");
        assert_eq!(catalog.resolve("en", "ui.absent").text, "[ui.absent]");
        assert_eq!(
            *catalog.logged.lock().unwrap(),
            ["ui.absent".into(), "ui.cancel".into()].into()
        );
    }

    #[test]
    fn lay_002_q1564_layout_text_brackets_unresolved_ids_once_strings_are_loaded() {
        // No strings asset at all: a control shows nothing, and STR-004 logs nothing.
        let empty = Catalog::new("en").unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.layout_text("en", "ui.absent"), None);
        assert!(empty.logged.lock().unwrap().is_empty());

        // Any strings asset, here only a language other than the default: STR-004's `[the.id]`, logged once.
        let mut catalog = Catalog::new("en").unwrap();
        let table = parse_source("ko", "ui", "[ui]\nok = '확인'".as_bytes()).unwrap();
        catalog
            .insert(&asset_path("ko", "ui").unwrap(), write(&table).unwrap())
            .unwrap();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.layout_text("ko", "ui.ok").as_deref(), Some("확인"));
        for _ in 0..2 {
            assert_eq!(
                catalog.layout_text("ko", "ui.absent").as_deref(),
                Some("[ui.absent]")
            );
            assert_eq!(
                catalog.layout_text("en", "other.absent").as_deref(),
                Some("[other.absent]")
            );
        }
        assert_eq!(
            *catalog.logged.lock().unwrap(),
            ["other.absent".into(), "ui.absent".into()].into()
        );
    }

    #[test]
    fn str_012_at_arguments_resolve_in_the_requested_language() {
        let mut catalog = Catalog::new("en").unwrap();
        for (language, source) in [
            ("en", "war.name = 'Field Exercise'\nwar.other = 'Border'"),
            ("ko", "[war]\nname = '야전'"),
        ] {
            let path = asset_path(language, "war").unwrap();
            let table = parse_source(language, "war", source.as_bytes()).unwrap();
            catalog.insert(&path, write(&table).unwrap()).unwrap();
        }
        assert_eq!(catalog.argument("KO", "@war.name"), "야전");
        assert_eq!(catalog.argument("ko", "@war.other"), "Border");
        assert_eq!(catalog.argument("en", "@war.absent"), "war.absent");
        assert_eq!(catalog.argument("en", "@@player"), "@player");
        assert_eq!(catalog.argument("en", "Plain @ name"), "Plain @ name");
        assert_eq!(catalog.argument("en", "@"), "");
    }

    #[test]
    fn t_str_06_exact_layout_and_lookup() {
        let source = b"'ui.ok.tip' = '{unfinished'\nui.ok = \"e\\u0301 {name}\"\nui.empty = ''";
        let table = parse_source("en", "ui", source).unwrap();
        assert_eq!(write(&table).unwrap(), SAMPLE);

        let reader = read(SAMPLE, PATH).unwrap();
        assert_eq!(reader.language(), "en");
        assert_eq!(reader.namespace(), "ui");
        assert_eq!(reader.get("ui.empty"), Some(""));
        assert_eq!(reader.get("ui.ok"), Some("e\u{301} {name}"));
        assert_eq!(reader.get("ui.ok.tip"), Some("{unfinished"));
        for id in ["", "ui", "ui.a", "ui.ok.more", "ui.z"] {
            assert_eq!(reader.get(id), None);
        }
        let empty: &[u8] = include_bytes!("../../fuzz/corpus/strings_read/empty.csstr");
        assert_eq!(read(empty, PATH).unwrap().entries().count(), 0);
        assert_eq!(write(&parse_source("en", "ui", b"").unwrap()).unwrap(), empty);
    }

    #[test] // STR-003: dotted keys, tables and quoted keys give the same IDs; bad sources are refused.
    fn str_003_source_key_forms_compile_to_ids_and_bad_sources_are_refused() {
        let dotted = b"ui.login.connect = 'Connect'\n'ui.ok.tip' = 'Tip'\nui.ok = 'OK'";
        let tables = b"[ui]\nok = 'OK'\n'ok.tip' = 'Tip'\n[ui.login]\nconnect = 'Connect'";
        let compiled = [dotted.as_slice(), tables.as_slice()]
            .map(|source| write(&parse_source("pt-br", "ui", source).unwrap()).unwrap());
        assert_eq!(compiled[0], compiled[1]);
        let path = asset_path("pt-br", "ui").unwrap();
        assert_eq!(path, "strings/pt-br/ui.csstr");
        let reader = read(&compiled[0], &path).unwrap();
        assert_eq!(
            reader.entries().collect::<Vec<_>>(),
            [
                ("ui.login.connect", "Connect"),
                ("ui.ok", "OK"),
                ("ui.ok.tip", "Tip")
            ]
        );

        let refuse = |source: &str| parse_source("en", "ui", source.as_bytes()).unwrap_err();
        assert!(matches!(refuse("ui.count = 3"), TableError::Type(id) if id == "ui.count"));
        assert!(matches!(refuse("[ui.list]\nitems = ['a']"), TableError::Type(_)));
        assert!(matches!(refuse("'ui.bad id' = 'x'"), TableError::Id(_)));
        assert!(matches!(
            refuse("ui.a = 'x'\n'ui.a' = 'y'"),
            TableError::Duplicate(id) if id.as_str() == "ui.a"
        ));
        assert!(matches!(
            refuse("hud.a = 'x'"),
            TableError::NamespaceMismatch { .. }
        ));
        assert!(parse_source("EN", "ui", b"").is_err());
    }

    fn corrupt_section(tag: csb::Tag, edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let file = Csb::parse(SAMPLE, KIND).unwrap();
        let mut edit = Some(edit);
        let mut writer = Writer::new(KIND, VERSION);
        for (current, bytes) in file.sections() {
            let mut bytes = bytes.to_vec();
            if current == tag {
                edit.take().unwrap()(&mut bytes);
            }
            writer = writer.push(current, bytes);
        }
        writer.finish()
    }

    #[test]
    fn t_str_06_rejects_malformed_compiled_assets() {
        let file = Csb::parse(SAMPLE, KIND).unwrap();
        let mut sections = file.sections();
        let (_, head) = sections.next().unwrap();
        let (_, keys) = sections.next().unwrap();
        let (_, text) = sections.next().unwrap();
        let wrong_order = Writer::new(KIND, VERSION)
            .push(HEAD, head.to_vec())
            .push(TEXT, text.to_vec())
            .push(KEYS, keys.to_vec())
            .finish();
        let unknown_section = Writer::new(KIND, VERSION)
            .push(HEAD, head.to_vec())
            .push(KEYS, keys.to_vec())
            .push(TEXT, text.to_vec())
            .push(*b"MORE", vec![1])
            .finish();
        let cases = [
            ("section order", wrong_order),
            ("extra section", unknown_section),
            (
                "count over limit",
                corrupt_section(HEAD, |b| b[..4].copy_from_slice(&(MAX_ENTRIES + 1).to_le_bytes())),
            ),
            ("count too large", corrupt_section(HEAD, |b| b[0] = 25)),
            ("count too small", corrupt_section(HEAD, |b| b[0] = 2)),
            ("head flags", corrupt_section(HEAD, |b| b[4] = 1)),
            ("invalid language", corrupt_section(HEAD, |b| b[10] = b'1')),
            ("uppercase language", corrupt_section(HEAD, |b| b[11] = b'N')),
            ("invalid namespace", corrupt_section(HEAD, |b| b[14] = b'.')),
            ("wrong namespace in ID", corrupt_section(KEYS, |b| b[16] = b'x')),
            ("empty ID", corrupt_section(KEYS, |b| b[4] = 0)),
            ("unordered IDs", corrupt_section(KEYS, |b| b[19] = b'z')),
            ("invalid ID UTF-8", corrupt_section(KEYS, |b| b[19] = 0xff)),
            ("initial key offset", corrupt_section(KEYS, |b| b[0] = 1)),
            ("key trailing data", corrupt_section(KEYS, |b| b.push(0))),
            ("text UTF-8", corrupt_section(TEXT, |b| b[16] = 0xff)),
            ("split UTF-8", corrupt_section(TEXT, |b| b[8] = 2)),
            ("text NUL", corrupt_section(TEXT, |b| b[16] = 0)),
            ("decreasing text offsets", corrupt_section(TEXT, |b| b[4] = 11)),
            ("initial text offset", corrupt_section(TEXT, |b| b[0] = 1)),
            (
                "short text pool",
                corrupt_section(TEXT, |b| {
                    b.pop();
                }),
            ),
        ];
        for (reason, bytes) in cases {
            assert!(read(bytes, PATH).is_err(), "accepted {reason}");
        }
        for path in ["strings/en/item.csstr", "strings/de/ui.csstr", "strings/en.csstr"] {
            assert!(read(SAMPLE, path).is_err(), "accepted {path}");
        }
        for end in 0..(SAMPLE.len() - (csb::ALIGN - 1)) {
            assert!(read(&SAMPLE[..end], PATH).is_err(), "accepted prefix {end}");
        }
    }

    #[test]
    fn t_str_06_identity_and_text_limits() {
        for (language, namespace) in [
            ("e", "ui"),
            ("en-US", "ui"),
            ("en-12345678-12345679-12345670-12345671", "ui"),
            ("en", ""),
            ("en", "ui.extra"),
            ("en", &"a".repeat(65)),
        ] {
            assert!(parse_source(language, namespace, b"").is_err());
        }
        assert!(parse_source("abcdefghijklmnopqrst", "ui", b"").is_err());
        assert!(parse_source("pt-br", &"a".repeat(64), b"").is_ok());
        let at_limit = "é".repeat(MAX_TEXT_BYTES / 2) + "!";
        let source = format!("ui.text = '{at_limit}'");
        let mut table = parse_source("en", "ui", source.as_bytes()).unwrap();
        assert_eq!(
            read(write(&table).unwrap(), PATH).unwrap().get("ui.text"),
            Some(at_limit.as_str())
        );
        table.entries.get_mut("ui.text").unwrap().push('!');
        assert!(write(&table).is_err());
        let oversized = corrupt_section(TEXT, |bytes| {
            let last = MAX_TEXT_BYTES + 1;
            bytes[8..12].copy_from_slice(&(last as u32).to_le_bytes());
            bytes[12..16].copy_from_slice(&(last as u32).to_le_bytes());
            bytes.resize(16 + last, b'x');
        });
        assert!(read(oversized, PATH).is_err());
    }

    const ARGS_SOURCE: &[u8] = br#"
ui.ok = "OK"
ui.greet = { text = "{who} greets {whom}", args = ["whom", "who"] }
[ui.score]
text = "{name}: {points:int}"
args = ["name", "points"]
"#;
    const ARGS_SAMPLE: &[u8] = include_bytes!("../../fuzz/corpus/strings_read/ui_args.csstr");

    fn section_tags(bytes: &[u8]) -> Vec<csb::Tag> {
        Csb::parse(bytes, KIND)
            .unwrap()
            .sections()
            .map(|(tag, _)| tag)
            .collect()
    }

    #[test] // STR-005A: a table entry with `text` and `args` declares the key's arguments beside plain strings.
    fn str_005a_sources_declare_arguments_as_table_entries() {
        let table = parse_source("en", "ui", ARGS_SOURCE).unwrap();
        assert_eq!(
            table.entries.keys().map(StringId::as_str).collect::<Vec<_>>(),
            ["ui.greet", "ui.ok", "ui.score"]
        );
        assert_eq!(table.get("ui.greet"), Some("{who} greets {whom}"));
        assert_eq!(table.get("ui.score"), Some("{name}: {points:int}"));
        assert_eq!(
            table.args("ui.greet"),
            Some(&["whom".to_owned(), "who".to_owned()][..])
        );
        assert_eq!(
            table.args("ui.score"),
            Some(&["name".to_owned(), "points".to_owned()][..])
        );
        assert_eq!(table.args("ui.ok"), None);
        assert_eq!(table.args.len(), 2);

        // A table without an `args` list is still a namespace of IDs, even one holding `text` or a string `args`.
        let nested = parse_source("en", "ui", b"[ui.menu]\ntext = 'Text'\nargs = 'Arguments'").unwrap();
        assert_eq!(
            nested.entries.keys().map(StringId::as_str).collect::<Vec<_>>(),
            ["ui.menu.args", "ui.menu.text"]
        );
        assert!(nested.args.is_empty());

        // Names follow the formatter's placeholder rule, including dotted names; eight is the limit.
        let eight = parse_source(
            "en",
            "ui",
            b"ui.max = { text = '', args = ['a', 'b', 'c', 'd', 'e', 'f', 'g', '_h.i9'] }",
        )
        .unwrap();
        assert_eq!(eight.args("ui.max").unwrap().len(), MAX_ARGS);
        // A declared key is an entry like any other: a second definition is a duplicate.
        assert!(matches!(
            parse_source("en", "ui", b"ui.a = { text = 'x', args = ['n'] }\n'ui.a' = 'y'").unwrap_err(),
            TableError::Duplicate(id) if id.as_str() == "ui.a"
        ));
    }

    #[test] // STR-005A: bad declarations are refused, naming the key and the problem.
    fn str_005a_bad_declarations_are_refused_with_the_key() {
        let refuse = |entry: &str| {
            let error = parse_source("en", "ui", format!("ui.msg = {entry}").as_bytes()).unwrap_err();
            assert!(error.to_string().contains("\"ui.msg\""), "{error}");
            match error {
                TableError::Args { id, reason } if id == "ui.msg" => reason,
                other => panic!("{entry}: {other:?}"),
            }
        };
        assert_eq!(
            refuse("{ text = '', args = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i'] }"),
            ArgsError::Count(9)
        );
        assert_eq!(refuse("{ text = 'x', args = [] }"), ArgsError::Count(0));
        for name in ["", "1st", "a b", "a..b", "a.", "{a}", "a:int", "é"] {
            assert_eq!(
                refuse(&format!("{{ text = 'x', args = ['{name}'] }}")),
                ArgsError::Name(name.to_owned()),
                "{name:?}"
            );
        }
        assert_eq!(
            refuse("{ text = 'x', args = ['a', 'b', 'a'] }"),
            ArgsError::Duplicate("a".into())
        );
        for shape in [
            "{ args = ['a'] }",
            "{ text = 3, args = ['a'] }",
            "{ text = 'x', args = ['a'], note = 'y' }",
            "{ text = 'x', args = [1] }",
            "{ text = 'x', args = [['a']] }",
        ] {
            assert_eq!(refuse(shape), ArgsError::Shape, "{shape}");
        }
        // The text itself is still checked like a plain entry.
        assert!(matches!(
            parse_source("en", "ui", b"ui.msg = { text = \"\\u0000\", args = ['a'] }").unwrap_err(),
            TableError::Text(id) if id == "ui.msg"
        ));
    }

    #[test] // STR-005: ARGS is written after TEXT only when a key declares, one record per key, and reads back.
    fn str_005_args_section_round_trips_and_is_optional() {
        let table = parse_source("en", "ui", ARGS_SOURCE).unwrap();
        let bytes = write(&table).unwrap();
        assert_eq!(bytes, ARGS_SAMPLE);
        assert_eq!(section_tags(&bytes), [HEAD, KEYS, TEXT, ARGS]);
        let file = Csb::parse(&bytes, KIND).unwrap();
        // Per key in ID order (greet, ok, score): a u8 count, then each name as a CSB string.
        assert_eq!(
            file.get(ARGS).unwrap().bytes(28).unwrap(),
            b"\x02\x04\x00whom\x03\x00who\x00\x02\x04\x00name\x06\x00points"
        );
        let reader = read(bytes.as_slice(), PATH).unwrap();
        assert_eq!(reader.args("ui.greet"), Some(vec!["whom", "who"]));
        assert_eq!(reader.args("ui.score"), Some(vec!["name", "points"]));
        for id in ["ui.ok", "ui.absent", "", "ui.z"] {
            assert_eq!(reader.args(id), None, "{id}");
        }
        assert_eq!(reader.get("ui.greet"), Some("{who} greets {whom}"));
        assert_eq!(reader.get("ui.ok"), Some("OK"));

        // The same strings without declarations: no ARGS, and the bytes of a plain source.
        let mut plain = table.clone();
        plain.args.clear();
        let plain_bytes = write(&plain).unwrap();
        assert_eq!(section_tags(&plain_bytes), [HEAD, KEYS, TEXT]);
        let reader = read(plain_bytes.as_slice(), PATH).unwrap();
        assert!(reader.entries().all(|(id, _)| reader.args(id).is_none()));
        let source = "ui.ok = 'OK'\nui.greet = '{who} greets {whom}'\nui.score = '{name}: {points:int}'";
        assert_eq!(
            write(&parse_source("en", "ui", source.as_bytes()).unwrap()).unwrap(),
            plain_bytes
        );
        // The golden file without declarations still reads, and has none.
        let sample = read(SAMPLE, PATH).unwrap();
        assert!(sample.entries().all(|(id, _)| sample.args(id).is_none()));

        // The size limit counts ARGS.
        assert!(write_with_limit(&table, bytes.len()).is_ok());
        assert!(matches!(
            write_with_limit(&table, bytes.len() - 1),
            Err(TableError::Size(_))
        ));
    }

    #[test] // STR-005A: the writer refuses declarations for missing keys and bad names.
    fn str_005a_writer_checks_declarations() {
        let mut table = parse_source("en", "ui", ARGS_SOURCE).unwrap();
        table.args.insert(StringId("ui.absent".into()), vec!["a".into()]);
        assert!(matches!(
            write(&table),
            Err(TableError::Args { id, reason: ArgsError::Undefined }) if id == "ui.absent"
        ));
        let mut table = parse_source("en", "ui", ARGS_SOURCE).unwrap();
        table
            .args
            .insert(StringId("ui.ok".into()), vec!["a".into(), "a".into()]);
        assert!(matches!(
            write(&table),
            Err(TableError::Args {
                reason: ArgsError::Duplicate(_),
                ..
            })
        ));
        table.args.insert(StringId("ui.ok".into()), Vec::new());
        assert!(matches!(
            write(&table),
            Err(TableError::Args {
                reason: ArgsError::Count(0),
                ..
            })
        ));
    }

    fn corrupt_args(edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let file = Csb::parse(ARGS_SAMPLE, KIND).unwrap();
        let mut edit = Some(edit);
        let mut writer = Writer::new(KIND, VERSION);
        for (current, bytes) in file.sections() {
            let mut bytes = bytes.to_vec();
            if current == ARGS {
                edit.take().unwrap()(&mut bytes);
            }
            writer = writer.push(current, bytes);
        }
        writer.finish()
    }

    #[test] // STR-005, STR-005A: readers check the optional ARGS section before any lookup.
    fn str_005_rejects_malformed_args_sections() {
        assert!(read(corrupt_args(|_| {}), PATH).is_ok());
        let file = Csb::parse(ARGS_SAMPLE, KIND).unwrap();
        let sections: Vec<_> = file
            .sections()
            .map(|(tag, bytes)| (tag, bytes.to_vec()))
            .collect();
        let reordered = |order: &[usize]| {
            order
                .iter()
                .fold(Writer::new(KIND, VERSION), |writer, &i| {
                    writer.push(sections[i].0, sections[i].1.clone())
                })
                .finish()
        };
        let with_extra = Writer::new(KIND, VERSION);
        let with_extra = sections
            .iter()
            .fold(with_extra, |writer, (tag, bytes)| {
                writer.push(*tag, bytes.clone())
            })
            .push(*b"MORE", vec![0])
            .finish();
        let cases = [
            ("ARGS before TEXT", reordered(&[0, 1, 3, 2])),
            ("ARGS first", reordered(&[3, 0, 1, 2])),
            ("section after ARGS", with_extra),
            ("too many names", corrupt_args(|b| b[0] = 9)),
            ("count past the names", corrupt_args(|b| b[0] = 3)),
            ("invalid name", corrupt_args(|b| b[3] = b'1')),
            ("name with a space", corrupt_args(|b| b[4] = b' ')),
            (
                "duplicate names",
                corrupt_args(|b| {
                    b.splice(1..7, *b"\x03\x00who");
                }),
            ),
            ("name UTF-8", corrupt_args(|b| b[4] = 0xff)),
            ("trailing byte", corrupt_args(|b| b.push(0))),
            (
                "truncated record",
                corrupt_args(|b| {
                    b.pop();
                }),
            ),
            ("missing records", corrupt_args(|b| b.truncate(12))),
            ("no declarations", corrupt_args(|b| *b = vec![0; 3])),
            ("empty section", corrupt_args(Vec::clear)),
        ];
        for (reason, bytes) in cases {
            assert!(read(bytes, PATH).is_err(), "accepted {reason}");
        }
        for end in 0..(ARGS_SAMPLE.len() - (csb::ALIGN - 1)) {
            assert!(read(&ARGS_SAMPLE[..end], PATH).is_err(), "accepted prefix {end}");
        }
    }

    // STR-005A (Q-1723): a key's declaration is the default language's. A translation's own declaration, even one
    // `cs-pack` would refuse for differing, is not consulted, nor is one for a key the default language does not
    // declare.
    #[test]
    fn str_005a_q1723_catalog_args_are_the_default_languages() {
        let mut catalog = Catalog::new("fr").unwrap();
        for (language, source) in [
            (
                "fr",
                "[war]\nwon = { text = '{winner} bat {other}', args = ['other', 'winner'] }\n\
                 lost = { text = '{side} perd', args = ['side'] }\nplain = '{a} {b}'",
            ),
            (
                "de",
                "[war]\nwon = '{other} {winner}'\nlost = { text = '{side}', args = ['side', 'extra'] }\n\
                 plain = { text = '{b} {a}', args = ['b', 'a'] }\nonly = { text = '{c}', args = ['c'] }",
            ),
        ] {
            let path = asset_path(language, "war").unwrap();
            let table = parse_source(language, "war", source.as_bytes()).unwrap();
            catalog.insert(&path, write(&table).unwrap()).unwrap();
        }
        assert_eq!(catalog.args("war.won"), Some(vec!["other", "winner"]));
        assert_eq!(catalog.args("war.lost"), Some(vec!["side"]));
        assert_eq!(catalog.args("war.plain"), None);
        assert_eq!(catalog.args("war.only"), None);
        assert_eq!(catalog.args("war.absent"), None);
        assert_eq!(catalog.args("other.absent"), None);
        assert_eq!(catalog.args("plain"), None);
    }
}
