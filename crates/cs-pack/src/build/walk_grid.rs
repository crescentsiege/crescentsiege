mod generate;
mod source;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use cs_formats::walk::WalkGrid;
use cs_pack_core::{AssetId, Limits};
use cs_profile::Profile;

use crate::files::{self, Context, Result};

use super::zone::Assets;
use source::{Mode, Recipe};

pub(super) const SOURCE_SUFFIX: &str = ".walk.toml";

#[derive(Default)]
pub(super) struct Sources {
    recipes: BTreeMap<AssetId, Recipe>,
    images: BTreeSet<AssetId>,
}

impl Sources {
    pub(super) fn discover(folder: &Path, limits: &Limits) -> Result<Self> {
        let mut sources = Self::default();
        cs_pack_core::folder::walk(folder, "", &mut |path, id| -> Result<()> {
            if id.as_str().ends_with(SOURCE_SUFFIX) {
                super::check_count(sources.recipes.len() + 1, limits, &path)?;
                let recipe = Recipe::parse(&files::read(&path, limits.max_asset_size)?).at(&path)?;
                if let Mode::Image(image) = &recipe.mode {
                    sources.images.insert(image.clone());
                }
                sources.recipes.insert(id, recipe);
            }
            Ok(())
        })?;
        Ok(sources)
    }

    pub(super) fn is_image(&self, source: &AssetId) -> bool {
        self.images.contains(source)
    }

    pub(super) fn has_generated(&self) -> bool {
        self.recipes
            .values()
            .any(|recipe| matches!(recipe.mode, Mode::Generate))
    }

    pub(super) fn build(
        &self,
        folder: &Path,
        source: &AssetId,
        assets: &Assets<'_>,
        profile: &Profile,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        let recipe = self.recipes.get(source).ok_or("missing walk grid recipe")?;
        let (header, cells) = match &recipe.mode {
            Mode::Image(image) => (|| {
                let path = folder.join(image.as_str());
                let data = files::read(&path, max_bytes)?;
                recipe.decode_image(&data, max_bytes).at(&path)
            })()
            .context("image")?,
            Mode::Generate => {
                generate::cells(recipe, source, assets, profile, max_bytes).context("generate")?
            }
        };
        Ok(WalkGrid { header, cells }.to_bytes()?)
    }
}
