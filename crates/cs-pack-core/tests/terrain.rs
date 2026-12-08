#![allow(clippy::unwrap_used)]

use cs_pack_core::{AssetKind, FolderRules};

#[test]
fn pkg_082_compiled_terrain_kind_inference() {
    let rules = FolderRules::default();
    assert_eq!(
        rules.kind_for(&"zones/test/ground.csterrain".parse().unwrap()),
        Some(AssetKind::Terrain)
    );
    assert_eq!(
        rules.kind_for(&"zones/test/ground.terrain.toml".parse().unwrap()),
        None
    );
}
