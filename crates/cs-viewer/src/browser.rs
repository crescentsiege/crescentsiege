//! Asset browser model: grouping resolved assets by kind, searching by asset ID, and selection.

use cs_pack_core::{AssetId, AssetKind, BlobHash, PackageName, Resolver, Role};

/// Display groups in the asset browser sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssetGroup {
    Mesh,
    Character,
    Skeleton,
    Animation,
    Part,
    Plug,
    Texture,
    Others,
}

impl AssetGroup {
    /// All groups in display order.
    pub const ALL: [Self; 8] = [
        Self::Mesh,
        Self::Character,
        Self::Skeleton,
        Self::Animation,
        Self::Part,
        Self::Plug,
        Self::Texture,
        Self::Others,
    ];

    /// Maps a package [`AssetKind`] to its browser group.
    pub const fn from_kind(kind: AssetKind) -> Self {
        match kind {
            AssetKind::Mesh => Self::Mesh,
            AssetKind::Character => Self::Character,
            AssetKind::Skeleton => Self::Skeleton,
            AssetKind::Animation => Self::Animation,
            AssetKind::Part => Self::Part,
            AssetKind::Plug => Self::Plug,
            AssetKind::Texture => Self::Texture,
            AssetKind::Table
            | AssetKind::Strings
            | AssetKind::Font
            | AssetKind::Terrain
            | AssetKind::Zone
            | AssetKind::Environment
            | AssetKind::Effect
            | AssetKind::Layout
            | AssetKind::Sound
            | AssetKind::Music
            | AssetKind::Profile
            | AssetKind::Script
            | AssetKind::Events
            | AssetKind::Raw => Self::Others,
        }
    }

    /// Human-readable group heading.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mesh => "mesh",
            Self::Character => "character",
            Self::Skeleton => "skeleton",
            Self::Animation => "animation",
            Self::Part => "part",
            Self::Plug => "plug",
            Self::Texture => "texture",
            Self::Others => "others",
        }
    }
}

/// Summary metadata for one resolved asset displayed in the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetSummary {
    pub id: AssetId,
    pub kind: AssetKind,
    pub group: AssetGroup,
    pub format: u32,
    pub role: Role,
    pub size: u64,
    pub stored_size: u64,
    pub hash: BlobHash,
    pub package_name: PackageName,
    pub package_version: String,
}

/// Resolved assets indexed for grouping, search, and selection in the viewer.
#[derive(Debug, Clone, Default)]
pub struct AssetCatalog {
    assets: Vec<AssetSummary>,
    selected: Option<AssetId>,
}

impl AssetCatalog {
    /// Builds a catalog from all resolved assets in `resolver` (sorted by asset ID).
    pub fn from_resolver(resolver: &Resolver) -> Self {
        let assets = resolver
            .assets_for(Role::Both)
            .map(|resolved| {
                let entry = resolved.entry();
                let pkg = resolved.package();
                AssetSummary {
                    id: entry.id.clone(),
                    kind: entry.kind,
                    group: AssetGroup::from_kind(entry.kind),
                    format: entry.format,
                    role: entry.role,
                    size: entry.size,
                    stored_size: entry.stored_size,
                    hash: entry.hash,
                    package_name: pkg.name.clone(),
                    package_version: pkg.version.to_string(),
                }
            })
            .collect();
        Self {
            assets,
            selected: None,
        }
    }

    /// Builds a catalog directly from summaries (sorted by asset ID). Useful in tests.
    #[cfg(test)]
    pub fn from_summaries(mut assets: Vec<AssetSummary>) -> Self {
        assets.sort_by(|a, b| a.id.cmp(&b.id));
        Self {
            assets,
            selected: None,
        }
    }

    /// Total number of resolved assets in the package.
    pub fn total_count(&self) -> usize {
        self.assets.len()
    }

    /// Returns the first asset with `AssetKind::Mesh`, if any (used by `--smoke-test`).
    pub fn first_mesh(&self) -> Option<&AssetSummary> {
        self.assets.iter().find(|a| a.kind == AssetKind::Mesh)
    }

    /// Selects the first mesh asset if one exists, returning its ID.
    pub fn select_first_mesh(&mut self) -> Option<&AssetId> {
        let id = self.first_mesh().map(|a| a.id.clone());
        self.selected = id;
        self.selected.as_ref()
    }

    /// Sets the current asset by ID if present in the catalog.
    pub fn select(&mut self, id: AssetId) -> bool {
        if self.assets.iter().any(|a| a.id == id) {
            self.selected = Some(id);
            true
        } else {
            false
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
    }

    /// Returns the currently selected asset ID, if any.
    pub fn selected_id(&self) -> Option<&AssetId> {
        self.selected.as_ref()
    }

    /// Returns metadata for the currently selected asset, if any.
    pub fn selected(&self) -> Option<&AssetSummary> {
        let id = self.selected.as_ref()?;
        self.assets.iter().find(|a| &a.id == id)
    }

    /// Returns assets grouped by [`AssetGroup`] in display order, filtered by a
    /// case-insensitive substring match against the asset ID.
    pub fn grouped_search(&self, query: &str) -> Vec<(AssetGroup, Vec<&AssetSummary>)> {
        let needle = query.trim().to_ascii_lowercase();
        let mut buckets: [Vec<&AssetSummary>; 8] = Default::default();
        for asset in &self.assets {
            if !needle.is_empty() && !asset.id.as_str().contains(&needle) {
                continue;
            }
            let idx = group_index(asset.group);
            if let Some(bucket) = buckets.get_mut(idx) {
                bucket.push(asset);
            }
        }
        AssetGroup::ALL.into_iter().zip(buckets).collect()
    }
}

const fn group_index(group: AssetGroup) -> usize {
    match group {
        AssetGroup::Mesh => 0,
        AssetGroup::Character => 1,
        AssetGroup::Skeleton => 2,
        AssetGroup::Animation => 3,
        AssetGroup::Part => 4,
        AssetGroup::Plug => 5,
        AssetGroup::Texture => 6,
        AssetGroup::Others => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(id: &str, kind: AssetKind) -> AssetSummary {
        AssetSummary {
            id: id.parse().unwrap(),
            kind,
            group: AssetGroup::from_kind(kind),
            format: 1,
            role: Role::Client,
            size: 128,
            stored_size: 64,
            hash: BlobHash::digest(id.as_bytes()),
            package_name: "test.pkg".parse().unwrap(),
            package_version: "1.0.0".to_owned(),
        }
    }

    fn sample_catalog() -> AssetCatalog {
        AssetCatalog::from_summaries(vec![
            summary("meshes/barrel.glb", AssetKind::Mesh),
            summary("meshes/crate.glb", AssetKind::Mesh),
            summary("chars/hero.cschr", AssetKind::Character),
            summary("chars/hero.skel.glb", AssetKind::Skeleton),
            summary("chars/hero_walk.csclips", AssetKind::Animation),
            summary("chars/hero_chest.part.glb", AssetKind::Part),
            summary("chars/sword.csplug", AssetKind::Plug),
            summary("textures/wood.ktx2", AssetKind::Texture),
            summary("tables/items.cstbl", AssetKind::Table),
            summary("tools/raw_note.bin", AssetKind::Raw),
        ])
    }

    #[test]
    fn groups_all_kinds_in_spec_order() {
        let catalog = sample_catalog();
        let grouped = catalog.grouped_search("");
        let counts: Vec<(AssetGroup, usize)> = grouped.iter().map(|(g, items)| (*g, items.len())).collect();

        assert_eq!(
            counts,
            vec![
                (AssetGroup::Mesh, 2),
                (AssetGroup::Character, 1),
                (AssetGroup::Skeleton, 1),
                (AssetGroup::Animation, 1),
                (AssetGroup::Part, 1),
                (AssetGroup::Plug, 1),
                (AssetGroup::Texture, 1),
                (AssetGroup::Others, 2),
            ]
        );
    }

    #[test]
    fn searches_by_asset_id_case_insensitively() {
        let catalog = sample_catalog();
        let grouped = catalog.grouped_search("HERO");
        let matched: Vec<&str> = grouped
            .iter()
            .flat_map(|(_, items)| items.iter().map(|a| a.id.as_str()))
            .collect();

        assert_eq!(
            matched,
            vec![
                "chars/hero.cschr",
                "chars/hero.skel.glb",
                "chars/hero_walk.csclips",
                "chars/hero_chest.part.glb",
            ]
        );
    }

    #[test]
    fn search_with_no_matches_returns_empty_groups() {
        let catalog = sample_catalog();
        let grouped = catalog.grouped_search("does_not_exist");
        assert_eq!(grouped.len(), 8);
        assert!(grouped.iter().all(|(_, items)| items.is_empty()));
    }

    #[test]
    fn selects_first_mesh_and_allows_switching_selection() {
        let mut catalog = sample_catalog();
        assert!(catalog.selected().is_none());

        let first = catalog.select_first_mesh().unwrap().clone();
        assert_eq!(first.as_str(), "meshes/barrel.glb");
        assert_eq!(
            catalog.selected().map(|a| a.id.as_str()),
            Some("meshes/barrel.glb")
        );

        assert!(catalog.select("textures/wood.ktx2".parse().unwrap()));
        assert_eq!(
            catalog.selected().map(|a| a.id.as_str()),
            Some("textures/wood.ktx2")
        );
        assert!(!catalog.select("missing/asset.bin".parse().unwrap()));
    }
}
