use std::collections::BTreeMap;

use cs_engine::assets::{Result, TextureGroups};
use cs_engine::scene::DebugViews;
use cs_render::settings::Quality;
use cs_render::{Brightness, Multisampling, RenderSettings};
use cs_world::effects::EffectDetail;
use toml::Value;

#[derive(Debug)]
pub(super) struct Settings {
    pub render: RenderSettings,
    pub texture_groups: TextureGroups,
    pub view_distance: Option<u16>,
    world: bool,
    pub debug: DebugViews,
    pub reduced_detail: bool,
    pub character_limit: Option<usize>,
    pub shadows: Option<bool>,
    pub weapon_effects: bool,
    pub effect_detail: EffectDetail,
    pub effect_primitive_limit: Option<u32>,
    pub effect_distance: Option<u8>,
    pub audio_effects: Option<bool>,
    pub ignored: Vec<String>,
}

impl Settings {
    pub fn from_values(
        render: RenderSettings,
        values: &BTreeMap<String, Value>,
        world: bool,
    ) -> Result<Self> {
        let mut settings = Self {
            render,
            texture_groups: TextureGroups::default(),
            view_distance: None,
            world,
            debug: DebugViews::default(),
            reduced_detail: false,
            character_limit: None,
            shadows: None,
            weapon_effects: true,
            effect_detail: EffectDetail::Full,
            effect_primitive_limit: None,
            effect_distance: None,
            audio_effects: None,
            ignored: Vec::new(),
        };
        for (key, value) in values {
            if matches!(key.as_str(), "video" | "effects" | "debug" | "audio")
                && let Some(table) = value.as_table()
            {
                for (name, value) in table {
                    settings.apply(&format!("{key}.{name}"), value)?;
                }
            } else {
                settings.apply(key, value)?;
            }
        }
        settings.ignored.sort();
        settings.ignored.dedup();
        Ok(settings)
    }

    fn apply(&mut self, key: &str, value: &Value) -> Result<()> {
        let invalid = || format!("invalid capture setting {key:?}: {value}");
        let boolean = || value.as_bool().ok_or_else(invalid);
        match key {
            "video.brightness" => {
                let exponent = value
                    .as_float()
                    .or_else(|| value.as_integer().map(|n| n as f64))
                    .filter(|v| (0.5..=2.0).contains(v))
                    .ok_or_else(invalid)?;
                self.render.brightness = Brightness::new(exponent)?;
            }
            "video.msaa" => {
                self.render.multisampling = Some(match value.as_str() {
                    Some("off") => Multisampling::Off,
                    Some("x2" | "2x") => Multisampling::X2,
                    Some("x4" | "4x") => Multisampling::X4,
                    _ => return Err(invalid().into()),
                });
            }
            "video.texture_quality" => self.render.texture_quality = quality(value).ok_or_else(invalid)?,
            "video.texture_quality_characters"
            | "video.texture_quality_objects"
            | "video.texture_quality_terrain" => {
                let target = match key {
                    "video.texture_quality_characters" => &mut self.texture_groups.characters,
                    "video.texture_quality_objects" => &mut self.texture_groups.objects,
                    _ => &mut self.texture_groups.terrain,
                };
                *target = if value.as_str() == Some("same") {
                    None
                } else {
                    Some(quality(value).ok_or_else(invalid)?)
                };
            }
            "video.view_distance" if self.world => {
                self.view_distance = Some(
                    value
                        .as_integer()
                        .and_then(|n| u16::try_from(n).ok())
                        .ok_or_else(invalid)?,
                );
            }
            "video.character_limit" if self.world => {
                let limit = value
                    .as_integer()
                    .filter(|n| *n == 0 || (10..=4096).contains(n))
                    .ok_or_else(invalid)?;
                self.character_limit = (limit > 0).then_some(limit as usize);
            }
            "video.character_detail" => {
                self.reduced_detail = match value.as_str() {
                    Some("normal") => false,
                    Some("reduced") => true,
                    _ => return Err(invalid().into()),
                };
            }
            "video.shadows" if self.world => self.shadows = Some(boolean()?),
            "effects.weapon_effects" => self.weapon_effects = boolean()?,
            "effects.detail" => {
                self.effect_detail = match value.as_str() {
                    Some("full") => EffectDetail::Full,
                    Some("reduced") => EffectDetail::Reduced,
                    _ => return Err(invalid().into()),
                };
            }
            "effects.primitive_limit" => {
                self.effect_primitive_limit = Some(
                    value
                        .as_integer()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(invalid)?,
                );
            }
            "audio.effects" => self.audio_effects = Some(boolean()?),
            "audio.effect_distance" => {
                self.effect_distance = Some(
                    value
                        .as_integer()
                        .filter(|n| (20..=48).contains(n))
                        .ok_or_else(invalid)? as u8,
                );
            }
            "debug.grid" if !self.world => self.debug.grid = boolean()?,
            "debug.wireframe" => self.debug.wireframe = boolean()?,
            "debug.bounds" if !self.world => self.debug.bounds = boolean()?,
            "debug.collision" => self.debug.collision = boolean()?,
            "debug.normals" if !self.world => self.debug.normals = boolean()?,
            _ => self.ignored.push(key.to_owned()),
        }
        Ok(())
    }
}

fn quality(value: &Value) -> Option<Quality> {
    match value.as_str()? {
        "low" => Some(Quality::Low),
        "medium" => Some(Quality::Medium),
        "high" => Some(Quality::High),
        _ => None,
    }
}
