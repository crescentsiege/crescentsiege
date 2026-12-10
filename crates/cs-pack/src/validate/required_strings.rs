//! Warn about string IDs the client can show that a self-contained package does not define in its default language
//! (STR-004 draws each as its ID in brackets). The IDs come from `cs_profile::engine::required_strings`.

use std::collections::BTreeSet;

use cs_formats::strings;
use cs_pack_core::AssetId;
use cs_profile::{
    Profile,
    engine::{fonts, required_strings::required_strings},
};

use crate::{
    files::{Context, Result},
    progress::Progress,
};

/// Print one warning per missing ID, naming the source file that would hold it. A package with no strings in its
/// default language is skipped, as is one that depends on or overlays other packages, which may define them.
pub(crate) fn warn_missing<'a>(
    profile: &Profile,
    assets: impl IntoIterator<Item = (&'a AssetId, &'a [u8])>,
    progress: &Progress,
) -> Result<()> {
    let language = strings::language_key(fonts::default_language(profile))?;
    let folder = format!("strings/{language}/");
    let mut defined = BTreeSet::new();
    let mut any = false;
    for (id, bytes) in assets {
        if !id.as_str().starts_with(&folder) {
            continue;
        }
        any = true;
        let table = strings::read(bytes, id.as_str()).context(id)?;
        defined.extend(table.entries().map(|(id, _)| id.to_owned()));
    }
    if !any {
        return Ok(());
    }
    for required in required_strings(profile) {
        if !defined.contains(&required.id) {
            progress.diagnostic(format_args!(
                "warning: {}",
                missing(&folder, &required.id, required.requirement)
            ));
        }
    }
    Ok(())
}

/// OPS-030A: string IDs that every published package set defines, because the server sends them in its own
/// notices (`server.shutdown_countdown`, argument `{seconds}`, in SRV-003's countdown; `report.new`, arguments
/// `{name}` and `{reporter}`, in GM-011's notice to GMs, Q-1701).
pub(crate) const RELEASE_STRINGS: [(&str, &str); 2] = [
    ("server.shutdown_countdown", "OPS-030A"),
    ("report.new", "OPS-030A"),
];

/// The warnings `cs-pack release` prints for each of `RELEASE_STRINGS` that the release's default `language` does
/// not define. `defined` holds the IDs of that language's strings assets. Only the ID is checked: a definition
/// that omits the argument is not missing.
pub(crate) fn release_warnings(language: &str, defined: &BTreeSet<String>) -> Vec<String> {
    let folder = format!("strings/{language}/");
    RELEASE_STRINGS
        .iter()
        .filter(|(id, _)| !defined.contains(*id))
        .map(|(id, requirement)| missing(&folder, id, requirement))
        .collect()
}

/// One missing-string warning, naming the source file in `folder` that would hold `id`.
fn missing(folder: &str, id: &str, requirement: &str) -> String {
    let namespace = id.split_once('.').map_or(id, |(namespace, _)| namespace);
    format!("{folder}{namespace}.toml: missing string {id} ({requirement}): the client shows [{id}]")
}
