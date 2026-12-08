//! Syntax checks for the identifiers tables use: column names, enum and flag names, string IDs (STR-002),
//! asset IDs (PKG-010) and asset kinds (PKG-050).
//!
//! `cs-formats` does not depend on `cs-pack-core` (ARCH-010 keeps the crates independent), so the asset-ID
//! syntax is checked here, locally, by the same rule PKG-010 states.

/// Longest column name, in bytes.
pub const MAX_COLUMN_NAME_LEN: usize = 64;
/// Longest enum or flag name, in bytes.
pub const MAX_SYMBOL_LEN: usize = 64;
/// Longest string ID (STR-002), in bytes.
pub const MAX_STRING_ID_LEN: usize = 128;
/// Longest asset ID (PKG-010), in bytes.
pub const MAX_ASSET_ID_LEN: usize = 255;
/// Longest table name, in bytes (a table name is an asset-ID path under `tables/`).
pub const MAX_TABLE_NAME_LEN: usize = 255;

/// The asset kinds of PKG-050, accepted in the `kinds` attribute of `asset` columns.
pub const ASSET_KINDS: &[&str] = &[
    "animation",
    "character",
    "effect",
    "environment",
    "font",
    "layout",
    "mesh",
    "music",
    "part",
    "plug",
    "profile",
    "raw",
    "script",
    "skeleton",
    "sound",
    "strings",
    "table",
    "terrain",
    "texture",
    "zone",
];

/// A column name: `[a-z_][a-z0-9_]*`, at most [`MAX_COLUMN_NAME_LEN`] bytes.
#[must_use]
pub fn is_valid_column_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    match bytes.first() {
        Some(b) if b.is_ascii_lowercase() || *b == b'_' => {}
        _ => return false,
    }
    bytes.len() <= MAX_COLUMN_NAME_LEN
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

/// An enum or flag name: `[a-z0-9_]+`, at most [`MAX_SYMBOL_LEN`] bytes.
#[must_use]
pub fn is_valid_symbol(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_SYMBOL_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A string ID (STR-002): lowercase `[a-z0-9_.]`, at most 128 bytes, dot-separated non-empty segments.
#[must_use]
pub fn is_valid_string_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_STRING_ID_LEN
        && id.split('.').all(|seg| {
            !seg.is_empty()
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

/// An asset ID (PKG-010): `/`-joined segments of lowercase ASCII `[a-z0-9_.-]`, at most 255 bytes, no empty,
/// `.` or `..` segments, no leading or trailing `/`.
#[must_use]
pub fn is_valid_asset_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ASSET_ID_LEN
        && id.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.' || b == b'-'
                })
        })
}

/// A table name used by `ref` columns: the part of the table's asset ID after `tables/`, so it follows the
/// asset-ID syntax (PKG-010).
#[must_use]
pub fn is_valid_table_name(name: &str) -> bool {
    name.len() <= MAX_TABLE_NAME_LEN && is_valid_asset_id(name)
}

/// One of the asset kinds of PKG-050.
#[must_use]
pub fn is_known_asset_kind(kind: &str) -> bool {
    ASSET_KINDS.contains(&kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names() {
        assert!(is_valid_column_name("id"));
        assert!(is_valid_column_name("_x9"));
        assert!(!is_valid_column_name(""));
        assert!(!is_valid_column_name("9a"));
        assert!(!is_valid_column_name("Id"));
        assert!(!is_valid_column_name("a-b"));
        assert!(!is_valid_column_name(&"a".repeat(65)));
    }

    #[test]
    fn string_ids() {
        assert!(is_valid_string_id("ui.login.connect"));
        assert!(is_valid_string_id("item.1001.name"));
        assert!(!is_valid_string_id(""));
        assert!(!is_valid_string_id("ui..x"));
        assert!(!is_valid_string_id(".ui"));
        assert!(!is_valid_string_id("UI.x"));
        assert!(!is_valid_string_id("ui-x"));
        assert!(is_valid_string_id(&"a".repeat(128)));
        assert!(!is_valid_string_id(&"a".repeat(129)));
    }

    #[test]
    fn asset_ids() {
        assert!(is_valid_asset_id("zones/plains/terrain.cster"));
        assert!(is_valid_asset_id("a"));
        assert!(!is_valid_asset_id(""));
        assert!(!is_valid_asset_id("/a"));
        assert!(!is_valid_asset_id("a/"));
        assert!(!is_valid_asset_id("a//b"));
        assert!(!is_valid_asset_id("a/../b"));
        assert!(!is_valid_asset_id("a/./b"));
        assert!(!is_valid_asset_id("A/b"));
        assert!(!is_valid_asset_id("a/\u{e9}"));
        assert!(is_valid_asset_id(&"a".repeat(255)));
        assert!(!is_valid_asset_id(&"a".repeat(256)));
    }

    #[test]
    fn kinds() {
        assert!(is_known_asset_kind("texture"));
        assert!(!is_known_asset_kind("textures"));
    }
}
