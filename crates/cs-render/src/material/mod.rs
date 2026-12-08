//! GPU material textures, per-instance animation and profile defaults (MESH-020–023).

use cs_profile::Profile;
use cs_profile::engine::render::{ADDRESS, ALPHA_TEST, FILTER, LOD_BIAS, MIP_FILTER};

use cs_formats::gltf::json::Value;
use cs_formats::mesh::{Address, Filter, FrameClock, MaterialError, MipFilter, TextureSource};
pub use cs_formats::mesh::{Material, MaterialDefaults};

use crate::resources::AssetId;
use crate::{LoadState, TextureAsset, TextureCache, TextureHandle, wgpu};

#[derive(Debug, thiserror::Error)]
#[error("invalid render.alpha_test: {0}")]
pub struct AlphaTestSettingError(#[source] MaterialError);

/// Reads MESH-023 defaults. Missing entries take the neutral engine defaults.
pub fn defaults_from_profile(profile: &Profile) -> Result<MaterialDefaults, AlphaTestSettingError> {
    let mut defaults = MaterialDefaults::default();
    if let Some(text) = profile.str(ALPHA_TEST).filter(|text| *text != "none") {
        let fields = Value::Object([("alpha_test".to_owned(), Value::string(text))].into());
        defaults.alpha_test = Material::from_json(&fields)
            .map_err(AlphaTestSettingError)?
            .alpha_test_or(&defaults);
    }
    defaults.filter = profile
        .str(FILTER)
        .and_then(Filter::from_name)
        .unwrap_or(defaults.filter);
    defaults.mip_filter = profile
        .str(MIP_FILTER)
        .and_then(MipFilter::from_name)
        .unwrap_or(defaults.mip_filter);
    defaults.lod_bias = profile
        .float(LOD_BIAS)
        .map_or(defaults.lod_bias, |value| value as f32);
    defaults.address = profile
        .str(ADDRESS)
        .and_then(Address::from_name)
        .unwrap_or(defaults.address);
    Ok(defaults)
}

/// A two-dimensional, filterable texture view with its logical UV scale. Use the format
/// selected by the active colour pipeline for colour artwork.
#[derive(Debug, Clone)]
pub struct MaterialTexture {
    pub view: wgpu::TextureView,
    pub uv_scale: [f32; 2],
}

impl MaterialTexture {
    /// The view a material draws for `handle`: the texture once ready, TEX-014's placeholder while it loads, and
    /// `None` (REN-024's pass-through) when it failed or is not 2D: the stand-in of a failed texture (ENG-056).
    pub fn from_handle(handle: &TextureHandle) -> Option<Self> {
        let (view, info) = handle.view_for_material()?;
        if info.is_some_and(|info| info.view_dimension != wgpu::TextureViewDimension::D2) {
            return None;
        }
        Some(Self {
            view,
            uv_scale: info.map_or([1.0; 2], |info| info.uv_scale),
        })
    }

    fn from_asset(asset: &TextureAsset, seconds: f64) -> Option<Self> {
        match asset {
            TextureAsset::Static(handle) => Self::from_handle(handle),
            TextureAsset::Sequence(sequence) => {
                if let Some(handle) = sequence.frame_at(seconds) {
                    Self::from_handle(&handle)
                } else {
                    let view = sequence.view_at(seconds);
                    match sequence.frame_at(seconds) {
                        Some(handle) => Self::from_handle(&handle),
                        None => (sequence.state() == LoadState::Loading).then_some(Self {
                            view,
                            uv_scale: [1.0; 2],
                        }),
                    }
                }
            }
        }
    }
}

/// Texture views selected for one draw, including explicit textures supplied by render targets
/// or tests. Empty slots pass their inputs through (REN-024).
#[derive(Debug, Clone, Default)]
pub struct MaterialViews {
    pub first: Option<MaterialTexture>,
    pub second: Option<MaterialTexture>,
}

#[derive(Debug, Default, Clone)]
enum FirstStage {
    #[default]
    None,
    Single(TextureAsset),
    Frames {
        fps: f32,
        frames: Vec<Option<TextureAsset>>,
    },
}

/// Loaded texture handles. Share between material instances and give each instance its own clock.
#[derive(Debug, Default, Clone)]
pub struct MaterialTextures {
    first: FirstStage,
    second: Option<TextureAsset>,
}

impl MaterialTextures {
    pub fn load(material: &Material, cache: &mut TextureCache) -> Result<Self, cs_pack_core::AssetIdError> {
        let mut load = |id: &str| id.parse::<AssetId>().map(|id| cache.load_asset(id));
        let first = match &material.texture {
            TextureSource::None => FirstStage::None,
            TextureSource::Single(id) => FirstStage::Single(load(id)?),
            TextureSource::Frames { fps, frames } => FirstStage::Frames {
                fps: *fps,
                frames: frames
                    .iter()
                    .map(|id| id.as_deref().map(&mut load).transpose())
                    .collect::<Result<_, _>>()?,
            },
        };
        let second = material
            .texture2
            .as_ref()
            .map(|stage| load(&stage.texture))
            .transpose()?;
        Ok(Self { first, second })
    }

    /// Select the texture frames for a draw. Only 2D assets provide classic UV samples.
    pub fn views(&self, clock: &MaterialClock) -> MaterialViews {
        let seconds = clock.seconds();
        let first = match &self.first {
            FirstStage::None => None,
            FirstStage::Single(asset) => MaterialTexture::from_asset(asset, seconds),
            FirstStage::Frames { frames, .. } => frames
                .get(clock.frame.frame())
                .and_then(Option::as_ref)
                .and_then(|asset| MaterialTexture::from_asset(asset, seconds)),
        };
        let second = self
            .second
            .as_ref()
            .and_then(|asset| MaterialTexture::from_asset(asset, seconds));
        MaterialViews { first, second }
    }
}

/// Animation time for an instance, with the MESH-022 reset rule for inline frames and elapsed
/// seconds for TEX-021 sequence assets (in either stage).
#[derive(Debug, Default, Clone, Copy)]
pub struct MaterialClock {
    elapsed: std::time::Duration,
    frame: FrameClock,
}

impl MaterialClock {
    pub fn advance(&mut self, elapsed: std::time::Duration, textures: &MaterialTextures) {
        self.elapsed = self.elapsed.saturating_add(elapsed);
        if let FirstStage::Frames { fps, frames } = &textures.first {
            self.frame.advance(elapsed.as_secs_f32(), *fps, frames.len());
        }
    }

    pub fn seconds(self) -> f64 {
        self.elapsed.as_secs_f64()
    }
}
