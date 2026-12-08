use std::collections::BTreeMap;

use cs_formats::environment::Environment;
use cs_formats::mesh::TextureSource;
use cs_formats::shape::ShapeAsset;
use cs_formats::terrain::WaterKind;
use cs_formats::zone::Zone;
use cs_pack_core::{AssetKind, Resolver};
use cs_render::TextureHandle;
use cs_render::material::MaterialTexture;
use cs_render::mesh::MeshHandle;
use cs_render::texture::{LoadState, TextureAsset};
use cs_render::world::objects::ShapeResources;
use cs_render::world::terrain::TerrainDraw;
use cs_world::{
    assembly,
    terrain::Terrain,
    zone::{ZoneRow, Zones},
};

use crate::assets::{Assets, PrerequisiteMissing, ReleaseProfile, Result, RuntimeProfile, TextureGroup};

pub fn load_zones(resolver: &Resolver, profile: &RuntimeProfile) -> Result<Option<Zones>> {
    let Some(table) = resolver.get(&"tables/zones.cstbl".parse()?) else {
        return Ok(None);
    };
    if table.entry().kind != AssetKind::Table {
        return Err("tables/zones.cstbl must be a table asset".into());
    }
    Ok(Some(assembly::zone_table(
        &profile.profile,
        &ReleaseProfile(resolver),
    )?))
}

pub(super) fn read(assets: &Assets, id: &str, kind: assembly::AssetKind) -> Result<Vec<u8>> {
    let kind = match kind {
        assembly::AssetKind::Zone => AssetKind::Zone,
        assembly::AssetKind::Terrain => AssetKind::Terrain,
        assembly::AssetKind::Environment => AssetKind::Environment,
        assembly::AssetKind::Shape => AssetKind::Mesh,
        assembly::AssetKind::Effect => AssetKind::Effect,
    };
    assets.read(id, kind)
}

/// Keep preload-only meshes and textures alive until the row changes.
#[derive(Debug, Default)]
pub(super) struct Preloads {
    meshes: Vec<MeshHandle>,
    textures: Vec<TextureAsset>,
}

impl Preloads {
    pub fn load(assets: &mut Assets, row: &ZoneRow<'_>) -> Result<Self> {
        let mut preloads = Self::default();
        assembly::preload(row, |id| {
            let key = id.parse()?;
            let entry = assets
                .resolver
                .get(&key)
                .ok_or_else(|| PrerequisiteMissing(id.to_owned()))?;
            match entry.entry().kind {
                // ENG-056: a preloaded mesh that fails draws nothing; streamed, it loads behind the screen.
                AssetKind::Mesh => preloads.meshes.push(assets.load_mesh(key)?),
                AssetKind::Texture => preloads.textures.push(assets.textures.load_asset(key)),
                kind => {
                    let bytes = assets.resolver.read(&key)?;
                    validate_preloaded(assets, id, kind, &bytes)?;
                }
            }
            Ok(())
        })?;
        // ENG-056: a preloaded texture that fails draws its stand-in; cs-render logs the failure once.
        if !preloads.textures.is_empty() {
            assets.finish_textures()?;
        }
        Ok(preloads)
    }
}

fn validate_preloaded(assets: &Assets, id: &str, kind: AssetKind, bytes: &[u8]) -> Result<()> {
    use cs_formats::{character, environment, terrain, zone};
    match kind {
        AssetKind::Terrain => terrain::validate(bytes)?,
        AssetKind::Zone if !id.ends_with(".cszsrv") => zone::validate(bytes)?,
        AssetKind::Environment => {
            let day_length =
                cs_world::environment::ClockSettings::from_profile(&assets.profile.profile).day_length;
            environment::validate(id, bytes, day_length)?;
        }
        AssetKind::Character => character::descriptor::validate(bytes).map(|_| ())?,
        AssetKind::Animation => character::validate_animation(bytes).map(|_| ())?,
        AssetKind::Skeleton => character::skeleton::validate(bytes).map(|_| ())?,
        AssetKind::Part => character::part::validate(bytes).map(|_| ())?,
        AssetKind::Plug => character::plug::validate(bytes).map(|_| ())?,
        AssetKind::Table => {
            let name = id
                .strip_prefix("tables/")
                .and_then(|id| id.strip_suffix(".cstbl"))
                .ok_or("invalid compiled table asset ID")?;
            assets.profile.profile.tables().open(name, bytes)?;
        }
        AssetKind::Script => {
            std::str::from_utf8(bytes)?;
        }
        _ => {}
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct ZoneResources {
    pub zone: Zone,
    pub shapes: BTreeMap<String, ShapeResources>,
    textures: Images,
}

impl ZoneResources {
    pub fn load(
        assets: &mut Assets,
        zone: Zone,
        terrain: Terrain,
        shapes: BTreeMap<String, ShapeAsset>,
    ) -> Result<(Self, TerrainDraw, Vec<TextureAsset>)> {
        let mut textures = Images::default();
        for id in zone.flags.iter().filter_map(|flag| flag.texture.as_ref()) {
            textures.request(assets, id)?;
        }
        for id in objective_flag_textures(&assets.profile.profile, &zone) {
            textures.request(assets, &id)?;
        }
        let mut water = Images::default();
        for id in terrain.asset().water.iter().flatten().map(|body| &body.texture) {
            water.request(assets, id)?;
        }
        let mut sequences = BTreeMap::new();
        for river in terrain
            .asset()
            .water
            .iter()
            .flatten()
            .filter(|body| body.kind == WaterKind::River)
        {
            let id = &river.caustics;
            if !sequences.contains_key(id) {
                let key = require_texture(assets, id)?;
                sequences.insert(
                    id.clone(),
                    TextureAsset::Sequence(assets.textures.load_sequence(key)),
                );
            }
        }
        assets.finish_textures()?;
        textures.report_stand_ins();
        water.report_stand_ins();
        for texture in sequences.values() {
            report_stand_in(texture);
        }
        let terrain = assets.with_texture_group(Some(TextureGroup::Terrain), |assets| {
            load_terrain(assets, terrain)
        })?;
        let shapes =
            assets.with_texture_group(Some(TextureGroup::Objects), |assets| load_objects(assets, shapes))?;
        // Keep the water handles alive through WaterDraw construction.
        let water = water.textures.into_values();
        let water = sequences.into_values().chain(water).collect();
        Ok((
            Self {
                zone,
                shapes,
                textures,
            },
            terrain,
            water,
        ))
    }

    pub fn flag_view(&self, id: &str) -> Option<MaterialTexture> {
        self.textures.view(id)
    }
}

fn objective_flag_textures(profile: &cs_profile::Profile, zone: &Zone) -> Vec<String> {
    use cs_profile::ProfileValue::{Int, List, Record, Str};
    profile
        .list("wkc.objective_flags")
        .unwrap_or_default()
        .iter()
        .filter_map(|value| {
            let Record(row) = value else { return None };
            let (Some(Int(slot)), Some(List(textures))) = (row.get("slot"), row.get("textures")) else {
                return None;
            };
            zone.flags
                .iter()
                .any(|flag| i64::from(flag.emblem_slot) == *slot)
                .then_some(textures)
        })
        .flatten()
        .filter_map(|value| {
            let Record(row) = value else { return None };
            let Str(texture) = row.get("texture")? else {
                return None;
            };
            Some(texture.clone())
        })
        .collect()
}

fn load_objects(
    assets: &mut Assets,
    shapes: BTreeMap<String, ShapeAsset>,
) -> Result<BTreeMap<String, ShapeResources>> {
    let mut material_images = BTreeMap::new();
    let mut shape_resources = BTreeMap::new();
    for (id, shape) in shapes {
        for material in shape.mesh_asset().materials() {
            let ids: Box<dyn Iterator<Item = &str>> = match &material.texture {
                TextureSource::None => Box::new(std::iter::empty()),
                TextureSource::Single(id) => Box::new(std::iter::once(id.as_str())),
                TextureSource::Frames { frames, .. } => Box::new(frames.iter().filter_map(Option::as_deref)),
            };
            for id in ids.chain(material.texture2.iter().map(|stage| stage.texture.as_str())) {
                if !material_images.contains_key(id) {
                    let key = require_texture(assets, id)?;
                    material_images.insert(id.to_owned(), assets.textures.load_asset(key));
                }
            }
        }
        // The shape draws its mesh once resident and nothing if it fails (ENG-056); its bounds and collision
        // come from the shape parsed above, so zone entry does not wait for the mesh while loads stream.
        let mesh = assets.load_mesh(id.parse()?)?;
        shape_resources.insert(id, ShapeResources::new(shape, mesh, &mut assets.textures)?);
    }
    assets.finish_textures()?;
    for texture in material_images.values() {
        report_stand_in(texture);
    }
    Ok(shape_resources)
}

fn load_terrain(assets: &mut Assets, terrain: Terrain) -> Result<TerrainDraw> {
    let mut textures = Images::default();
    let data = terrain.asset();
    // The light map first: its size is checked on the CPU below, so it is the one texture zone entry waits for.
    for id in data
        .light_map
        .iter()
        .map(|map| &map.texture)
        .chain(data.tiles.iter().flatten())
        .chain(data.colour_map.iter().flat_map(|map| &map.records))
    {
        textures.request(assets, id)?;
    }
    assets.finish_textures()?;
    textures.report_stand_ins();
    if let Some(map) = &data.light_map
        && let Some(TextureAsset::Static(texture)) = textures.textures.get(&map.texture)
    {
        // ENG-070: the only wait left while textures stream (ENG-077), since the size check reads the texture.
        assets.finish_texture(texture)?;
        // ENG-056: a light map that failed to load draws its stand-in: the terrain draws without it (WRN-023).
        if let Some(info) = texture.info() {
            let side = (data.header.samples_per_side - 1) * u32::from(map.texels_per_cell);
            // TER §2.5 (Q-254): any colour texture with alpha; its mip levels are used as stored.
            if info.source_width != side || info.source_height != side {
                return Err(
                    format!("terrain light map {} must be a {side}×{side} image", map.texture).into(),
                );
            }
        }
    }
    Ok(TerrainDraw::new(terrain, &mut assets.textures)?)
}

#[derive(Debug, Default)]
pub(super) struct Images {
    textures: BTreeMap<String, TextureAsset>,
    /// Requested textures not yet looked at by [`Self::report_stand_ins`].
    unreported: Vec<String>,
}

impl Images {
    pub fn request(&mut self, assets: &mut Assets, id: &str) -> Result<()> {
        if !id.is_empty() && !self.textures.contains_key(id) {
            let key = require_texture(assets, id)?;
            self.textures
                .insert(id.to_owned(), TextureAsset::Static(assets.textures.load(key)));
            self.unreported.push(id.to_owned());
        }
        Ok(())
    }

    pub fn request_effect_frame(&mut self, assets: &mut Assets, id: &str) -> Result<()> {
        if !self.textures.contains_key(id) {
            let key = require_texture(assets, id)?;
            self.textures
                .insert(id.to_owned(), assets.textures.load_asset(key));
            self.unreported.push(id.to_owned());
        }
        Ok(())
    }

    /// Logs, once each, the requested textures that finished but draw their stand-in (ENG-056); those still
    /// loading are looked at by a later call.
    pub fn report_stand_ins(&mut self) {
        let textures = &self.textures;
        self.unreported.retain(|id| {
            let Some(texture) = textures.get(id) else {
                return false;
            };
            if texture.state() == LoadState::Loading {
                return true;
            }
            report_stand_in(texture);
            false
        });
    }

    /// The texture's view for a material, or `None` for REN-024's pass-through: cs-render's stand-in for a
    /// texture that failed or is not 2D (ENG-056, `MaterialTexture::from_handle`). While loading, TEX-014's
    /// placeholder.
    pub fn view(&self, id: &str) -> Option<MaterialTexture> {
        match self.textures.get(id)? {
            TextureAsset::Static(texture) => MaterialTexture::from_handle(texture),
            TextureAsset::Sequence(sequence) => MaterialTexture::from_handle(sequence.frames()?.first()?),
        }
    }
}

#[derive(Debug)]
pub(super) struct EnvironmentTextures(Images);

impl EnvironmentTextures {
    pub fn load(assets: &mut Assets, data: &Environment) -> Result<Self> {
        let mut textures = Images::default();
        let sky = &data.sky;
        let weather = &data.weather;
        for id in [
            &sky.sun_disc,
            &sky.sun_glow,
            &sky.sun_flare,
            &sky.moon,
            &weather.snow_texture,
        ]
        .into_iter()
        .chain(&sky.clouds)
        .chain(&weather.petal_textures)
        {
            textures.request(assets, id)?;
        }
        assets.finish_textures()?;
        textures.report_stand_ins();
        Ok(Self(textures))
    }

    pub fn view(&self, id: &str) -> Option<MaterialTexture> {
        self.0.view(id)
    }
}

fn require_texture(assets: &Assets, id: &str) -> Result<cs_pack_core::AssetId> {
    let key = id.parse()?;
    let asset = assets
        .resolver
        .get(&key)
        .ok_or_else(|| PrerequisiteMissing(id.to_owned()))?;
    if asset.entry().kind != AssetKind::Texture {
        return Err(format!("{id} is {}, expected texture", asset.entry().kind).into());
    }
    Ok(key)
}

fn is_2d(texture: &TextureHandle) -> bool {
    texture
        .info()
        .is_some_and(|info| info.view_dimension == wgpu::TextureViewDimension::D2)
}

/// ENG-056: a zone texture that failed, or that is not the 2D texture a material needs, draws its stand-in
/// instead of failing the zone entry; only the zone, terrain and environment assets do that (ENG-075, ZON-091).
/// cs-render logs a failed load once; this logs a texture that loaded with the wrong shape.
fn report_stand_in(texture: &TextureAsset) {
    let valid = match texture {
        TextureAsset::Static(texture) => is_2d(texture),
        TextureAsset::Sequence(sequence) => sequence.frames().is_some_and(|frames| frames.iter().all(is_2d)),
    };
    if texture.state() == LoadState::Ready && !valid {
        tracing::warn!(
            texture = %texture.id(),
            "not a 2D material texture; it draws its stand-in (ENG-056)"
        );
    }
}
