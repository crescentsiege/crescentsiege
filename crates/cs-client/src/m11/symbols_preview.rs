//! Capture and live render hosts share symbol textures with the zone flag pass.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::layout::Rect;
use cs_render::{ColourPipeline, GpuDevice, wgpu};
use cs_ui::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

use crate::{
    front::FrontRuntime,
    items::preview::{AreaModel, PreviewRequest},
};

use super::{CHARACTER, CHARACTER_TEXTURE, PREVIEW, PREVIEW_TEXTURE};

pub(crate) fn dynamic(id: &str) -> bool {
    id.starts_with("@social-symbol-") || matches!(id, PREVIEW_TEXTURE | CHARACTER_TEXTURE)
}

#[derive(Debug, Default)]
pub(crate) struct GpuTextures {
    textures: BTreeMap<String, (u64, wgpu::TextureView)>,
}

impl GpuTextures {
    pub fn sync(&mut self, gpu: &GpuDevice, colour: ColourPipeline, front: &FrontRuntime) {
        let mut live = BTreeSet::new();
        front.symbol_pixels(|id, generation, [width, height], pixels, used| {
            if !used {
                return;
            }
            live.insert(id.to_owned());
            if self
                .textures
                .get(id)
                .is_some_and(|(current, _)| *current == generation)
            {
                return;
            }
            let size = wgpu::Extent3d {
                width: u32::from(width),
                height: u32::from(height),
                depth_or_array_layers: 1,
            };
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("clan symbol"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: colour.color_texture_format(wgpu::TextureFormat::Rgba8Unorm),
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            gpu.queue().write_texture(
                texture.as_image_copy(),
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size.width * 4),
                    rows_per_image: Some(size.height),
                },
                size,
            );
            self.textures.insert(
                id.to_owned(),
                (generation, texture.create_view(&Default::default())),
            );
        });
        self.textures.retain(|id, _| live.contains(id));
    }

    pub fn views(&self) -> BTreeMap<String, wgpu::TextureView> {
        self.textures
            .iter()
            .map(|(id, (_, view))| (id.clone(), view.clone()))
            .collect()
    }

    pub fn view(&self, id: &str) -> Option<wgpu::TextureView> {
        self.textures.get(id).map(|(_, view)| view.clone())
    }
}

impl FrontRuntime {
    pub(crate) fn symbol_character_preview(&self) -> Option<PreviewRequest> {
        let rect = self.symbol_area(CHARACTER, "area_chr")?;
        let equipment = self.world_entities()?.own_entity()?.outfit.equipment.clone();
        self.equipped_preview((rect, equipment))
    }

    pub(crate) fn symbol_preview_overlay(&self) -> Option<PreviewOverlay> {
        self.clan.symbols.registration.pixels()?;
        let (window, rect) = if let Some(rect) = self.symbol_area(CHARACTER, "area_chr") {
            (CHARACTER, rect)
        } else {
            (PREVIEW, self.symbol_area(PREVIEW, "area_crest")?)
        };
        let root = self.ui.windows.window(self.clan_window(window)?)?.tree.root()?;
        let character = window == CHARACTER;
        // CSC-084: the character model shows in `area_chr` at that area's place in the drawing order (LAY-002,
        // Q-1646); the name and crest over it draw after the window's controls.
        let model = character
            .then(|| self.clan_node(CHARACTER, "area_chr"))
            .flatten()
            .map(|area| AreaModel {
                root,
                area,
                quad: quad(CHARACTER_TEXTURE, rect.map(|coordinate| coordinate as f32)),
            });
        let plate = character.then(|| {
            let size = self
                .content
                .profile
                .list("clans.symbol.draw_size")
                .and_then(|size| {
                    let [cs_profile::ProfileValue::Int(w), cs_profile::ProfileValue::Int(h)] = size else {
                        return None;
                    };
                    Some([*w as f32, *h as f32])
                })
                .unwrap_or([16.0; 2]);
            Plate {
                name: self.own_plate_name(),
                size,
                name_y: self
                    .content
                    .profile
                    .int("clans.symbol.preview_name_y")
                    .unwrap_or(15) as f32,
                gap: self.content.profile.int("clans.symbol.preview_gap").unwrap_or(2) as f32,
                scale: self.ui.windows.scale().factor() as f32,
            }
        });
        Some(PreviewOverlay {
            root,
            rect,
            plate,
            model,
        })
    }
}

#[derive(Debug)]
pub(crate) struct PreviewOverlay {
    pub root: cs_ui::NodeId,
    rect: Rect,
    plate: Option<Plate>,
    /// The character window's model, drawn with the window's controls rather than by [Self::draw].
    pub model: Option<AreaModel>,
}

#[derive(Debug)]
struct Plate {
    name: Option<cs_render::hud::world_text::Line>,
    size: [f32; 2],
    name_y: f32,
    gap: f32,
    scale: f32,
}

impl PreviewOverlay {
    pub fn draw(&self, controls: &mut cs_ui::controls::Controls, list: &mut UiDrawList) {
        let rect @ [l, t, r, _] = self.rect.map(|coordinate| coordinate as f32);
        let Some(plate) = &self.plate else {
            list.quads.push(quad(PREVIEW_TEXTURE, rect));
            return;
        };
        let Some(name) = &plate.name else { return };
        use cs_ui::text::{TextDraw, TextMetrics};
        let font = cs_formats::layout::Font {
            role: name.style.role.clone(),
            size: name.style.size,
            bold: name.style.bold,
            italic: false,
        };
        let metrics = controls.text_metrics().measure(&font, plate.scale, &name.text);
        let [width, height] = plate.size.map(|value| value * plate.scale);
        let ty = t - (metrics.line_height * 0.5).floor() + plate.name_y * plate.scale;
        let tx = l + ((r - l) * 0.5).floor() - (metrics.width * 0.5).floor();
        let right = tx - plate.gap * plate.scale;
        list.quads
            .push(quad(PREVIEW_TEXTURE, [right - width, ty, right, ty + height]));
        let _ = controls.draw_overlay_text(
            list,
            &font,
            plate.scale,
            &name.text,
            (
                TextDraw {
                    origin: [tx, ty],
                    colour: name.colour,
                    effect_offsets: Some(cs_render::hud::world_text::text_effect_offsets(name.style.effect)),
                    ..Default::default()
                },
                None,
            ),
        );
    }
}

fn quad(id: &str, rect: [f32; 4]) -> UiQuad {
    UiQuad {
        texture: UiTexture::MappedAsset {
            id: id.to_owned(),
            angle: 0.0,
        },
        rect,
        uv: [0.0, 0.0, 1.0, 1.0],
        colour: 0xffff_ffff,
        filter: UiFilter::Point,
    }
}
