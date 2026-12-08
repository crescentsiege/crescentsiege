//! Strings asset validator (STR-005, PKG-091).

use std::{
    fmt::Display,
    io::{self, Write},
};

use cs_formats::strings;
use cs_pack_core::AssetId;

use crate::files::Result;

pub(crate) fn validate(id: &AssetId, bytes: Vec<u8>) -> Result<Vec<u8>> {
    let table = strings::read(bytes.as_slice(), id.as_str())?;
    warn_templates(id, table.entries());
    Ok(bytes)
}

pub(crate) fn warn_templates<'a>(file: impl Display, entries: impl Iterator<Item = (&'a str, &'a str)>) {
    for (id, text) in entries {
        if let Err(error) = strings::format::validate(text) {
            let _ = writeln!(io::stderr().lock(), "warning: {file}: string {id}: {error}");
        }
    }
}
