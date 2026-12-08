use cs_pack_core::{AssetKind, FolderRules, Role};

#[test] // ZON-022 and PKG-082, client zone asset path and default role.
fn cszone_infers_zone_and_both() {
    let rules = FolderRules::default();
    let id = "zones/sample.cszone".parse().unwrap();
    assert_eq!(rules.kind_for(&id), Some(AssetKind::Zone));
    assert_eq!(rules.role_for(&id), Role::Both);
}
