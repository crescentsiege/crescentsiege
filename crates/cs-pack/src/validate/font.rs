//! Font asset validator (STR-020, STR-024, PKG-091).

use std::collections::BTreeMap;

use cs_formats::font;
use cs_pack_core::{AssetId, package::Licence};
use globset::{GlobBuilder, GlobMatcher};

use crate::files::Result;

pub(crate) fn validate(id: &AssetId, bytes: Vec<u8>) -> Result<Vec<u8>> {
    let info = font::validate(&bytes)?;
    match id.as_str().rsplit_once('.').map(|(_, extension)| extension) {
        Some("ttc" | "otc") if !info.collection => Err(format!("{id}: expected a font collection").into()),
        Some("ttf" | "otf" | "ttc" | "otc") => Ok(bytes),
        _ => Err(format!("{id}: expected a .ttf, .otf, .ttc or .otc extension").into()),
    }
}

/// `package.toml`'s `[licences]` (PKG-084): an SPDX identifier mapped to an array of globs.
pub(crate) type RuleTable = BTreeMap<String, Vec<toml::Spanned<String>>>;

/// PKG-084 licence rules in document order; the last matching glob wins.
pub(crate) struct Rules(Vec<(GlobMatcher, Licence)>);

impl Rules {
    pub(crate) fn new(entries: RuleTable) -> Result<Self> {
        let mut globs = Vec::new();
        for (identifier, patterns) in entries {
            let licence: Licence = identifier
                .parse()
                .map_err(|error| format!("[licences] {identifier:?}: {error}"))?;
            for pattern in patterns {
                globs.push((pattern.span().start, pattern.into_inner(), licence.clone()));
            }
        }
        globs.sort_by_key(|(start, _, _)| *start);
        let rules = globs
            .into_iter()
            .map(|(_, pattern, licence)| {
                let glob = GlobBuilder::new(&pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|error| format!("[licences] glob {pattern:?}: {error}"))?;
                Ok((glob.compile_matcher(), licence))
            })
            .collect::<Result<_>>()?;
        Ok(Self(rules))
    }

    /// The licence of the last glob matching `source`, for an asset of any kind (PKG-084).
    pub(crate) fn find(&self, source: &AssetId) -> Option<Licence> {
        self.0
            .iter()
            .rev()
            .find(|(glob, _)| glob.is_match(source.as_str()))
            .map(|(_, licence)| licence.clone())
    }

    /// A font's licence, which STR-024 requires.
    pub(crate) fn require(&self, source: &AssetId) -> Result<Licence> {
        self.find(source).ok_or_else(|| {
            format!("{source}: font requires an SPDX licence in package.toml [licences]").into()
        })
    }
}

/// STR-024: an `OFL-1.1` font needs the licence text `ofl.txt` in its own folder.
pub(crate) fn ofl_text_for(font: &AssetId) -> String {
    match font.as_str().rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/ofl.txt"),
        None => "ofl.txt".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // STR-024 and PKG-091.
    fn font_licences_use_last_matching_glob() {
        let rules = Rules::new(
            toml::from_str("\"OFL-1.1\" = [\"fonts/**\"]\n\"Apache-2.0\" = [\"fonts/ui.ttf\"]").unwrap(),
        )
        .unwrap();
        assert_eq!(
            rules.require(&"fonts/ui.ttf".parse().unwrap()).unwrap().as_str(),
            "Apache-2.0"
        );
        assert_eq!(
            rules.require(&"fonts/cjk.ttc".parse().unwrap()).unwrap().as_str(),
            "OFL-1.1"
        );
        assert!(rules.require(&"other/ui.ttf".parse().unwrap()).is_err());
        assert!(Rules::new(toml::from_str("\"Apache-2.0 OR MIT\" = [\"x/**\"]").unwrap()).is_err());
        assert!(toml::from_str::<RuleTable>("\"fonts/**\" = 'OFL-1.1'").is_err());
    }
    #[test] // STR-024 and PKG-091 through the package build.
    fn build_requires_and_publishes_font_licence() {
        use cs_pack_core::{BlobStore, Limits, PackageManifest};
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("store");
        let input = dir.path().join("input");
        let store = BlobStore::new(&out, Limits::default());
        let build =
            || crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default());

        fs::create_dir_all(input.join("fonts")).unwrap();
        let font = include_bytes!("../../../cs-formats/fuzz/corpus/font_validate/minimal.ttf");
        fs::write(input.join("fonts/ui.ttf"), font).unwrap();
        let descriptor = input.join("package.toml");
        let meta = "name = 'test'\nversion = '1.0.0'\n";
        fs::write(&descriptor, meta).unwrap();
        let error = build().unwrap_err().to_string();
        assert!(error.contains("[licences]"), "{error}");
        fs::write(
            &descriptor,
            format!("{meta}[licences]\n'CC0-1.0' = ['fonts/**']\n"),
        )
        .unwrap();
        let manifest = PackageManifest::read(&store, build().unwrap()).unwrap();
        assert_eq!(manifest.format_version(), 2);
        let asset = &manifest.assets()[0];
        assert_eq!(asset.licence.as_ref().unwrap().as_str(), "CC0-1.0");
        assert_eq!(store.read_asset(asset).unwrap(), font);

        fs::write(input.join("fonts/ui.ttf"), b"invalid").unwrap();
        let error = build().unwrap_err().to_string();
        assert!(error.contains("invalid OpenType file"), "{error}");
    }

    #[test] // T-STR-08 (STR-024, PKG-084) with spec#54's descriptor.
    fn t_str_08_licences_reach_every_matching_asset() {
        use cs_pack_core::{BlobStore, Limits, PackageManifest};
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("store");
        let input = dir.path().join("input");
        let store = BlobStore::new(&out, Limits::default());
        let build =
            || crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default());
        let font = include_bytes!("../../../cs-formats/fuzz/corpus/font_validate/minimal.ttf");
        fs::create_dir_all(input.join("fonts/sans")).unwrap();
        fs::create_dir_all(input.join("misc")).unwrap();
        fs::write(input.join("fonts/sans/regular.ttf"), font).unwrap();
        fs::write(input.join("misc/readme.bin"), b"unlicensed").unwrap();
        let descriptor = input.join("package.toml");
        let write_descriptor = || {
            fs::write(
                &descriptor,
                "name = 'crescent.fonts'\nversion = '0.1.0'\n[kinds]\nraw = ['fonts/*/ofl.txt', 'misc/**']\n\
                 [licences]\n'OFL-1.1' = ['fonts/*/*.ttf', 'fonts/*/*.otf', 'fonts/*/ofl.txt']\n",
            )
            .unwrap()
        };
        write_descriptor();
        // An OFL-1.1 font without ofl.txt beside it fails (STR-024).
        let error = build().unwrap_err().to_string();
        assert!(error.contains("fonts/sans/ofl.txt"), "{error}");
        fs::write(input.join("fonts/sans/ofl.txt"), b"SIL Open Font License 1.1").unwrap();
        let manifest = PackageManifest::read(&store, build().unwrap()).unwrap();
        let licence = |id: &str| {
            manifest
                .assets()
                .iter()
                .find(|asset| asset.id.as_str() == id)
                .unwrap()
                .licence
                .as_ref()
                .map(|licence| licence.as_str().to_owned())
        };
        assert_eq!(licence("fonts/sans/regular.ttf").as_deref(), Some("OFL-1.1"));
        assert_eq!(licence("fonts/sans/ofl.txt").as_deref(), Some("OFL-1.1"));
        assert_eq!(licence("misc/readme.bin"), None);
        // A font no glob matches fails; an expression is not an identifier.
        fs::write(
            &descriptor,
            "name = 'crescent.fonts'\nversion = '0.1.0'\n[kinds]\nraw = ['fonts/*/ofl.txt', 'misc/**']\n",
        )
        .unwrap();
        assert!(build().unwrap_err().to_string().contains("[licences]"));
        fs::write(&descriptor, "name = 'crescent.fonts'\nversion = '0.1.0'\n[kinds]\nraw = ['fonts/*/ofl.txt', 'misc/**']\n[licences]\n'OFL-1.1 OR MIT' = ['fonts/**']\n").unwrap();
        assert!(
            build()
                .unwrap_err()
                .to_string()
                .contains("SPDX licence identifier")
        );
        write_descriptor();
    }
}
