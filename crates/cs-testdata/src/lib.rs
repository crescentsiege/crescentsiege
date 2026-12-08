//! Deterministic generator for the Crescent Siege synthetic test content package
//! (`test.synthetic` 1.0.0, PKG-080, ARCH-031).
//!
//! Assets are synthesised in code or from embedded synthetic source fixtures.

mod captures;
mod character;
mod error;
pub mod front;
pub mod hud;
mod looks_fixture;
mod meshes;
mod profile_tables;
mod shapes;
pub mod smoke;
mod textures;
mod world;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use cs_pack_core::{AssetId, FolderRules};

pub use character::{PART_SLOTS, PLUG_SLOTS};
pub use error::Error;

/// Package name written to `package.toml`.
pub const PACKAGE_NAME: &str = "test.synthetic";
/// Package semantic version written to `package.toml`.
pub const PACKAGE_VERSION: &str = "1.0.0";

const PACKAGE_TOML: &str = "\
name = \"test.synthetic\"
version = \"1.0.0\"

[meshes]
\"meshes/*.glb\" = { quantize = false, compress = false }
\"meshes/variant_meshopt.glb\" = { quantize = false, compress = true }
\"meshes/variant_quantized_meshopt.glb\" = { quantize = true, compress = true }

[roles]
client = [\"tables/item_looks.toml\", \"tables/item_looks.cstbl\", \"tables/looks.toml\", \"tables/looks.cstbl\", \"tables/effects.toml\", \"tables/sound.toml\"]
";

/// Summary of the generated folder package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    /// Count of assets produced by a package build, grouped by asset kind.
    pub counts: BTreeMap<&'static str, usize>,
    /// Generated paths understood by the default folder kind rules, in sorted byte order.
    ///
    /// The folder also contains terrain and zone recipes and the images they consume.
    pub assets: Vec<String>,
}

impl Inventory {
    /// Number of assets a build produces from the generated package folder.
    #[must_use]
    pub fn total_assets(&self) -> usize {
        self.counts.values().sum()
    }
}

/// Builds every file of the `test.synthetic` 1.0.0 folder package in memory, keyed by
/// package-relative path (including `package.toml`).
///
/// The output is purely deterministic: two calls always return byte-identical maps (ARCH-031).
///
/// # Errors
/// Returns [`Error`] if any synthetic asset fails format construction or validation.
pub fn build_files() -> Result<BTreeMap<String, Vec<u8>>, Error> {
    let mut files = BTreeMap::new();
    files.insert("package.toml".to_owned(), PACKAGE_TOML.as_bytes().to_vec());

    let batches = [
        textures::generate_all()?,
        meshes::generate_all()?,
        shapes::generate_all()?,
        character::generate_all()?,
        profile_tables::generate_all()?,
        world::generate_all(),
    ];

    for batch in batches {
        for file in batch {
            if files.insert(file.id.clone(), file.bytes).is_some() {
                return Err(Error::ProfileOrTable {
                    asset_id: file.id,
                    message: "duplicate generated asset ID".into(),
                });
            }
        }
    }

    Ok(files)
}

/// Generates the complete `test.synthetic` 1.0.0 folder package at `out`.
///
/// Creates `out` and all subdirectories as needed and writes every file deterministically
/// (ARCH-031). Returns an [`Inventory`] of asset paths and per-kind counts.
///
/// # Errors
/// Returns [`Error`] on asset generation failure or filesystem I/O error.
pub fn generate(out: impl AsRef<Path>) -> Result<Inventory, Error> {
    write_files(out.as_ref(), build_files()?)
}

/// Generates the synthetic folder package with the extra looks and dressing fixtures.
///
/// # Errors
/// Returns [`Error`] on asset generation failure or filesystem I/O error.
pub fn generate_with_looks(out: impl AsRef<Path>) -> Result<Inventory, Error> {
    let mut files = build_files()?;
    looks_fixture::add_files(&mut files)?;
    write_files(out.as_ref(), files)
}

/// Generates the synthetic package extended with the M3 effect and sound capture assets.
///
/// # Errors
/// Returns an error on asset generation failure or filesystem I/O error.
pub fn generate_with_capture_assets(out: impl AsRef<Path>) -> Result<Inventory, Error> {
    let mut files = build_files()?;
    captures::add_assets(&mut files)?;
    write_files(out.as_ref(), files)
}

/// Writes synthetic timing recordings and effect manifests. Callers supply the reference PNGs.
///
/// # Errors
/// Returns an error when the folders or recordings cannot be written.
pub fn generate_capture_recordings(out: impl AsRef<Path>) -> Result<(), Error> {
    captures::recordings(out.as_ref())
}

fn write_files(out: &Path, files: BTreeMap<String, Vec<u8>>) -> Result<Inventory, Error> {
    let rules = FolderRules::default();

    fs::create_dir_all(out).map_err(|source| Error::Io {
        path: out.to_path_buf(),
        source,
    })?;

    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut assets = Vec::new();

    for (rel, bytes) in &files {
        let dest = out.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|source| Error::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        fs::write(&dest, bytes).map_err(|source| Error::Io { path: dest, source })?;

        if rel != "package.toml" && !world::is_build_input(rel) {
            let id: AssetId = rel.parse().map_err(|e| Error::ProfileOrTable {
                asset_id: rel.clone(),
                message: format!("invalid asset ID: {e}"),
            })?;
            let kind = rules.kind_for(&id).ok_or_else(|| Error::ProfileOrTable {
                asset_id: rel.clone(),
                message: "asset path has no inferred AssetKind".into(),
            })?;
            *counts.entry(kind.as_str()).or_insert(0) += 1;
            assets.push(rel.clone());
        }
    }

    for (kind, count) in world::DERIVED_ASSET_COUNTS {
        *counts.entry(kind).or_insert(0) += count;
    }
    Ok(Inventory { counts, assets })
}
