//! Strings asset validator (STR-005, STR-005A, PKG-091).

use std::{collections::BTreeMap, fmt::Display};

use cs_formats::strings::{self, CompiledTable, kinds::unfilled_formats};
use cs_pack_core::AssetId;
use cs_profile::engine::string_catalogues::engine_string;

use crate::{
    files::{Context, Result},
    progress::Progress,
};

pub(crate) fn validate(id: &AssetId, bytes: Vec<u8>, progress: &Progress) -> Result<Vec<u8>> {
    let table = strings::read(bytes.as_slice(), id.as_str())?;
    warn_templates(id, table.entries(), progress);
    warn_kinds(id, table.language(), table.entries(), progress);
    for (key, text) in table.entries() {
        if let Some(names) = table.args(key) {
            warn_undeclared(id, table.language(), key, text, &names, progress);
        }
    }
    Ok(bytes)
}

pub(crate) fn warn_templates<'a>(
    file: impl Display,
    entries: impl Iterator<Item = (&'a str, &'a str)>,
    progress: &Progress,
) {
    for (id, text) in entries {
        if let Err(error) = strings::format::validate(text) {
            progress.diagnostic(format_args!("warning: {file}: string {id}: {error}"));
        }
    }
}

/// STR-005A (Q-2628): each placeholder of an engine string's text (`cs_profile::engine::string_catalogues`) whose
/// format one of its name's kinds can't fill, once per name, format and kind. It still builds: the client shows the
/// slot as text when it gives a value of that kind (STR-013).
pub(crate) fn warn_kinds<'a>(
    file: impl Display,
    language: &str,
    entries: impl Iterator<Item = (&'a str, &'a str)>,
    progress: &Progress,
) {
    for (id, text) in entries {
        let Some(string) = engine_string(id) else {
            continue;
        };
        for unfilled in unfilled_formats(text, |name| string.kinds_of(name)) {
            let (name, format, kind) = (unfilled.name, unfilled.format, unfilled.kind);
            progress.diagnostic(format_args!(
                "warning: {file}: string {id} ({language}): placeholder {{{name}:{format}}}: the client gives \
                 {{{name}}} {kind} values, which that format can't fill (STR-005A)"
            ));
        }
    }
}

/// STR-005A: each placeholder a key's text uses that its argument declaration lacks, named once per key. It still
/// builds: at run time such a placeholder has no argument and shows as text (STR-013).
pub(crate) fn warn_undeclared(
    file: impl Display,
    language: &str,
    id: &str,
    text: &str,
    names: &[impl AsRef<str>],
    progress: &Progress,
) {
    let mut named = Vec::new();
    for placeholder in strings::format::placeholders(text) {
        if names.iter().any(|name| name.as_ref() == placeholder) || named.contains(&placeholder) {
            continue;
        }
        named.push(placeholder);
        progress.diagnostic(format_args!(
            "warning: {file}: string {id} ({language}): placeholder {{{placeholder}}} is not among its declared args"
        ));
    }
}

/// STR-005A (Q-1723): a key's argument declaration belongs to the key, and the default language's table makes it.
/// Each `(file, asset, bytes)` is a compiled strings asset; a translation that declares a key must declare exactly
/// what the default language's table of the same namespace declares. With `complete` false (a package whose other
/// strings come from packages it depends on or overlays), a namespace with no default-language table here is left
/// to release composition.
pub(crate) fn check_declarations<'a>(
    default_language: &str,
    assets: impl IntoIterator<Item = (impl Display, &'a AssetId, &'a [u8])>,
    complete: bool,
) -> Result<()> {
    let mut tables = Vec::new();
    for (file, id, bytes) in assets {
        tables.push((file, strings::read(bytes, id.as_str()).context(id)?));
    }
    let defaults: BTreeMap<&str, &CompiledTable<'_>> = tables
        .iter()
        .filter(|(_, table)| table.language() == default_language)
        .map(|(_, table)| (table.namespace(), table))
        .collect();
    for (file, table) in &tables {
        if table.language() == default_language {
            continue;
        }
        let default = defaults.get(table.namespace()).copied();
        if default.is_none() && !complete {
            continue;
        }
        for (key, _) in table.entries() {
            let Some(names) = table.args(key) else {
                continue;
            };
            let expected = default.and_then(|default| default.args(key));
            let language = table.language();
            match expected {
                Some(expected) if expected == names => {}
                Some(expected) => {
                    return Err(format!(
                        "{file}: string {key} ({language}): declares args {names:?}, but the default language \
                         ({default_language}) declares {expected:?}; a translation may only repeat the key's \
                         declaration (STR-005A)"
                    )
                    .into());
                }
                None => {
                    return Err(format!(
                        "{file}: string {key} ({language}): declares args {names:?}, but the default language \
                         ({default_language}) declares none; only the default language declares a key's args \
                         (STR-005A)"
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}
