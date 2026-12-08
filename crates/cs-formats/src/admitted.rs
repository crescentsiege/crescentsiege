//! The package asset format versions the packer writes and every reader admits (ARCH-012, PKG-031).
//!
//! This is the one table. `cs-pack` writes `current` into each manifest entry and admits `oldest..=current`
//! when it composes and verifies releases; `cs-viewer`, `cs-client`, `cs-server` and `cs-engine` admit the same
//! range when they resolve a release (`cs_pack_core::SupportedFormats::from_admitted`). A format bump changes this
//! table and nothing else, so the packer and the readers cannot drift apart (spec#60).

use crate::{character, effect, environment, font, layout, mesh, strings, table, terrain, texture, zone};

/// One asset kind's admitted versions. `kind` is the manifest spelling (PKG-031, `AssetKind::as_str`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admitted {
    pub kind: &'static str,
    /// The oldest version readers still accept.
    pub oldest: u32,
    /// The newest version readers accept. The packer writes it, except that a kind with several framings
    /// (`table`) writes the lowest one that can hold the asset.
    pub current: u32,
}

const fn kind(kind: &'static str, oldest: u32, current: u32) -> Admitted {
    Admitted {
        kind,
        oldest,
        current,
    }
}

/// Every asset kind (PKG-031), in manifest-name order.
pub const ADMITTED: &[Admitted] = &[
    kind(
        "animation",
        character::timeline::FORMAT_VERSION,
        character::timeline::FORMAT_VERSION,
    ),
    kind(
        "character",
        character::descriptor::FORMAT_VERSION,
        character::descriptor::FORMAT_VERSION,
    ),
    kind(
        "effect",
        effect::FORMAT_VERSION as u32,
        effect::FORMAT_VERSION as u32,
    ),
    kind(
        "environment",
        environment::FORMAT_VERSION,
        environment::FORMAT_VERSION,
    ),
    kind(
        "events",
        crate::events::FORMAT_VERSION,
        crate::events::FORMAT_VERSION,
    ),
    kind("font", font::FORMAT_VERSION, font::FORMAT_VERSION),
    kind("layout", layout::FORMAT_VERSION, layout::FORMAT_VERSION),
    // Format 3 includes the MESH-045 shape evaluation API. Versions 1 and 2 remain readable.
    kind("mesh", 1, mesh::FORMAT_VERSION),
    kind("music", 1, 1),
    // Format 3 adds shadow corner counts. Versions 1 and 2 remain readable.
    kind("part", 1, character::part::FORMAT_VERSION),
    // Plug format 2 carries the Q-211 cloak table; format 1 cloaks no longer validate.
    kind("plug", 2, character::plug::FORMAT_VERSION),
    kind("profile", 1, 1),
    kind("raw", 1, 1),
    kind("script", 1, 1),
    kind(
        "skeleton",
        character::skeleton::FORMAT_VERSION,
        character::skeleton::FORMAT_VERSION,
    ),
    kind("sound", 1, 1),
    // STR-005: compiled strings are CSB kind `S`, format version 1.
    kind("strings", strings::FORMAT_VERSION, strings::FORMAT_VERSION),
    // TBL-005, TBL-006: compiled tables have two framings. The packer writes version 1 unless the schema uses
    // compound keys or records, which need version 2; each manifest entry records its own table's version.
    kind(
        "table",
        table::FORMAT_VERSION as u32,
        table::EXTENDED_FORMAT_VERSION as u32,
    ),
    kind(
        "terrain",
        terrain::FORMAT_VERSION as u32,
        terrain::FORMAT_VERSION as u32,
    ),
    kind(
        "texture",
        texture::FORMAT_VERSION as u32,
        texture::FORMAT_VERSION as u32,
    ),
    kind("zone", zone::FORMAT_VERSION as u32, zone::FORMAT_VERSION as u32),
];

/// The newest version readers accept for `kind`: the version the packer writes, except for `table`, whose
/// plain schemas still write version 1 (see [`ADMITTED`]).
pub fn current(kind: &str) -> Option<u32> {
    ADMITTED
        .iter()
        .find(|entry| entry.kind == kind)
        .map(|entry| entry.current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // spec#60: the strings asset is STR-005's version 1, and every range is well formed and unique.
    fn admitted_table_is_consistent() {
        assert_eq!(current("strings"), Some(1));
        let mut kinds: Vec<_> = ADMITTED.iter().map(|entry| entry.kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert_eq!(kinds.len(), ADMITTED.len());
        assert!(
            ADMITTED
                .iter()
                .all(|entry| 1 <= entry.oldest && entry.oldest <= entry.current)
        );
    }
}
