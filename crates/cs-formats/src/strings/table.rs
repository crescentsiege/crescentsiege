use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    ops::Range,
    str,
    sync::{Mutex, PoisonError},
};

use super::{InvalidStringId, LanguageError, StringId, StringTable, language_key};
use crate::{
    csb::{self, Csb, Writer},
    table::ids::is_valid_string_id,
};

const KIND: u8 = b'S';
const VERSION: u16 = 1;
const HEAD: csb::Tag = *b"HEAD";
const KEYS: csb::Tag = *b"KEYS";
const TEXT: csb::Tag = *b"TEXT";
const SECTION_TABLE_END: usize = csb::HEADER_LEN + 3 * csb::ENTRY_LEN;
const MAX_NAMESPACE_BYTES: usize = 64;
const MAX_TEXT_BYTES: usize = 65_535;

pub const MAX_ENTRIES: u32 = 1_048_576;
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
    #[error("CSBS sections must be HEAD, KEYS and TEXT, in that order with zero padding")]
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
    let mut entries = BTreeMap::new();
    collect_source("", namespace, input, &mut entries)?;
    Ok(StringTable {
        language: language.to_owned(),
        namespace: namespace.to_owned(),
        entries,
    })
}

fn collect_source(
    prefix: &str,
    namespace: &str,
    input: toml::Table,
    entries: &mut BTreeMap<StringId, String>,
) -> Result<(), TableError> {
    for (key, value) in input {
        // Validate the component separately so an empty key cannot alias its parent.
        let part: StringId = key.parse()?;
        let id = if prefix.is_empty() {
            part
        } else {
            format!("{prefix}.{part}").parse()?
        };
        match value {
            toml::Value::Table(children) => collect_source(id.as_str(), namespace, children, entries)?,
            toml::Value::String(text) => {
                check_entry(namespace, id.as_str(), &text)?;
                if entries.len() == MAX_ENTRIES as usize {
                    return Err(TableError::Count);
                }
                match entries.entry(id) {
                    Entry::Vacant(entry) => {
                        entry.insert(text);
                    }
                    Entry::Occupied(entry) => return Err(TableError::Duplicate(entry.key().clone())),
                }
            }
            _ => return Err(TableError::Type(id.0)),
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
    let mut keys_len = offsets_len(count);
    let mut text_len = keys_len;
    let header_len = SECTION_TABLE_END.next_multiple_of(csb::ALIGN) + head.len().next_multiple_of(csb::ALIGN);
    for (id, text) in &table.entries {
        check_entry(&table.namespace, id.as_str(), text)?;
        keys_len += id.as_str().len();
        text_len += text.len();
        if header_len + keys_len + text_len > max_bytes {
            return Err(TableError::Size(max_bytes));
        }
    }
    if header_len + keys_len.next_multiple_of(csb::ALIGN) + text_len.next_multiple_of(csb::ALIGN) > max_bytes
    {
        return Err(TableError::Size(max_bytes));
    }
    Ok(Writer::new(KIND, VERSION)
        .push(HEAD, head.finish())
        .push(
            KEYS,
            write_section(table.entries.keys().map(StringId::as_str), keys_len),
        )
        .push(
            TEXT,
            write_section(table.entries.values().map(String::as_str), text_len),
        )
        .finish())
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
}

impl CompiledTable<'_> {
    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn get(&self, id: &str) -> Option<&str> {
        let keys = self.section(&self.keys)?;
        let mut low = 0;
        let mut high = self.count;
        while low < high {
            let middle = low + (high - low) / 2;
            match keys.get(middle)?.cmp(id) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return self.section(&self.text)?.get(middle),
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
    let (head, keys_bytes, text_bytes) = {
        let mut sections = file.sections();
        match (sections.next(), sections.next(), sections.next(), sections.next()) {
            (Some((HEAD, head)), Some((KEYS, keys)), Some((TEXT, text)), None) => (head, keys, text),
            _ => return Err(TableError::Sections),
        }
    };
    let start_of = |section: &[u8]| section.as_ptr().addr() - data.as_ptr().addr();
    let mut end = SECTION_TABLE_END;
    for section in [head, keys_bytes, text_bytes] {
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
        bytes,
    })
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

    pub fn resolve(&self, requested: &str, id: &str) -> Resolved<'_> {
        let requested = if requested.is_empty() {
            Cow::Borrowed(self.default_language.as_str())
        } else if requested.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Cow::Owned(requested.to_ascii_lowercase())
        } else {
            Cow::Borrowed(requested)
        };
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
}
