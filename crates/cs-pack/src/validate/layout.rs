//! Layout asset validator (LAY-001 to LAY-003, PKG-091).

use cs_pack_core::AssetId;

use crate::files::Result;

pub(crate) fn validate(_id: &AssetId, bytes: Vec<u8>) -> Result<Vec<u8>> {
    cs_formats::layout::validate(&bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use cs_pack_core::{AssetKind, BlobStore, Limits, PackageManifest};

    #[test] // PKG-082, PKG-091, LAY-040: build validates and ships layouts and the window registry.
    fn build_validates_layout_and_window_registry() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        let out = temp.path().join("store");
        fs::create_dir_all(input.join("ui")).unwrap();
        fs::create_dir_all(input.join("profile/ui")).unwrap();
        fs::write(input.join("package.toml"), "name = 'test'\nversion = '1.0.0'").unwrap();
        fs::write(
            input.join("profile/profile.toml"),
            "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'",
        )
        .unwrap();
        let layout_id = "ui/panel.cslayout";
        let registry_id = cs_formats::layout::registry::ASSET_ID;
        fs::write(
            input.join(layout_id),
            "format = 1\ndesign_size = [1024,768]\n[root]\nkind = 'window'\nrect = [0,0,30,20]",
        )
        .unwrap();
        fs::write(input.join(registry_id), "[panel]\nlayout = 'ui/panel.cslayout'").unwrap();

        let store = BlobStore::new(&out, Limits::default());
        let hash =
            crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default()).unwrap();
        let manifest = PackageManifest::read(&store, hash).unwrap();
        for (id, kind) in [(layout_id, AssetKind::Layout), (registry_id, AssetKind::Profile)] {
            assert!(
                manifest
                    .assets()
                    .iter()
                    .any(|asset| { asset.id.as_str() == id && asset.kind == kind && asset.format == 1 })
            );
        }

        for (id, invalid) in [
            (registry_id, "[panel]\nplace = 'invalid'"),
            (
                layout_id,
                "format = 1\ndesign_size = [1024,768]\n[root]\nkind = 'window'",
            ),
        ] {
            // Restore the valid registry before exercising the independent layout failure.
            let file = input.join(id);
            let valid = fs::read(&file).unwrap();
            fs::write(&file, invalid).unwrap();
            let error =
                crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default())
                    .unwrap_err();
            assert!(error.to_string().contains(id), "{error}");
            fs::write(file, valid).unwrap();
        }
    }
}
