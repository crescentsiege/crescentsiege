//! Source string compilation (STR-003).

use cs_formats::strings;
use cs_pack_core::{AssetId, AssetKind, shown};

use super::Input;
use crate::{
    files::Result,
    progress::Progress,
    validate::strings::{warn_kinds, warn_templates, warn_undeclared},
};

pub(super) fn compiled_id(kind: AssetKind, source: &AssetId) -> Result<Option<AssetId>> {
    if kind != AssetKind::Strings || !source.as_str().ends_with(".toml") {
        return Ok(None);
    }
    let (language, namespace) = source_parts(source)?;
    Ok(Some(strings::asset_path(language, namespace)?.parse()?))
}

pub(super) fn is_source(input: &Input) -> bool {
    input.kind.asset_kind == AssetKind::Strings && input.source.as_str().ends_with(".toml")
}

fn source_parts(source: &AssetId) -> Result<(&str, &str)> {
    source
        .as_str()
        .strip_prefix("strings/")
        .and_then(|path| path.strip_suffix(".toml"))
        .and_then(|path| path.split_once('/'))
        .ok_or_else(|| "expected a string source at strings/<lang>/<namespace>.toml".into())
}

pub(super) fn compile(
    input: &Input,
    bytes: &[u8],
    max_asset_size: u64,
    progress: &Progress,
) -> Result<Vec<u8>> {
    let (language, namespace) = source_parts(&input.source)?;
    let table = strings::parse_source(language, namespace, bytes)?;
    let entries = table
        .entries
        .iter()
        .map(|(id, text)| (id.as_str(), text.as_str()));
    warn_templates(shown(&input.path), entries.clone(), progress);
    warn_kinds(&input.source, language, entries, progress);
    for (id, names) in &table.args {
        if let Some(text) = table.get(id.as_str()) {
            warn_undeclared(&input.source, language, id.as_str(), text, names, progress);
        }
    }
    let max_bytes = usize::try_from(max_asset_size).unwrap_or(usize::MAX);
    Ok(strings::write_with_limit(&table, max_bytes)?)
}
