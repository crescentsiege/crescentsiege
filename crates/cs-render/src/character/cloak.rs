use cs_formats::character::cloak::{CloakLight, LodGrid};
use cs_formats::character::plug::Plug;
use cs_formats::mesh::{AlphaSource, Bounds, PrimitiveData, Texture2Uv};
use cs_profile::engine::entities::ShadowMaskFill;
use cs_world::character_runtime::cloak::CloakSimulation;

use crate::material::{MaterialTexture, MaterialViews};
use crate::passes::DrawKind;
use crate::shading::{Light, LightKind, Mat4, Vertex};
use crate::{GpuDevice, TextureHandle, wgpu};

use super::geometry::{Geometry, attribute};
use super::{CharacterError, CharacterTexture, PrimitiveDraw};

/// Per-instance cloak textures and RGB diffuse colour (CHR-040, CHR-043).
/// Supply a texture only when its GPU view is loaded.
#[derive(Debug, Default, Clone, Copy)]
pub struct CloakDressing<'a> {
    /// Base texture added to the lit colour.
    pub base: Option<&'a MaterialTexture>,
    /// Texture blended over the base and lit colour.
    pub blend: Option<CharacterTexture<'a>>,
    /// Texture substituted for the blend stage on the emblem cells.
    pub emblem: Option<CharacterTexture<'a>>,
    /// Diffuse RGB in the scene's working colour space.
    pub colour: [f32; 3],
}

impl<'a> CloakDressing<'a> {
    /// Dresses a non-clan cloak with its plug's resolved base texture.
    #[must_use]
    pub fn item(base: Option<&'a MaterialTexture>) -> Self {
        Self {
            base,
            ..Self::default()
        }
    }
    /// Resolves a streamed 2D texture for a cloak dressing once its real view is ready.
    #[must_use]
    pub fn loaded_view(texture: &TextureHandle) -> Option<MaterialTexture> {
        let info = texture.info()?;
        if info.view_dimension != wgpu::TextureViewDimension::D2 {
            return None;
        }
        Some(MaterialTexture {
            view: texture.view(),
            uv_scale: info.uv_scale,
        })
    }
}

/// Plug and simulated grid to draw at the selected character LOD.
#[derive(Debug, Clone, Copy)]
pub struct CloakDraw<'a> {
    pub plug: &'a Plug,
    pub joint: usize,
    /// Advance with the selected draw LOD before preparing the character draw.
    pub simulation: &'a CloakSimulation<'a>,
    /// The original grid primitive, supplying UVs and normal scales in grid order.
    pub grid: &'a PrimitiveData,
    pub dressing: CloakDressing<'a>,
}

#[allow(clippy::approx_constant)] // CHR-043 specifies these rounded components.
const DEFAULT_LIGHTS: [CloakLight; 2] = [
    CloakLight {
        direction: [0.0, 0.0, 1.0],
        colour: [1.0; 4],
    },
    CloakLight {
        direction: [0.0, -0.7071, -0.7071],
        colour: [1.0; 4],
    },
];

impl CloakDraw<'_> {
    pub(super) fn prepare(
        self,
        gpu: &GpuDevice,
        lod: usize,
        model: Mat4,
        draws: &mut Vec<PrimitiveDraw>,
        shadow: Option<ShadowMaskFill>,
    ) -> Result<(), CharacterError> {
        let Some(descriptor) = &self.plug.cloak else {
            return Err(CharacterError::Geometry("cloak draw requires a cloak plug"));
        };
        let Some(grid) = self.simulation.lod_grid(lod) else {
            return Ok(());
        };
        let positions = self.simulation.positions();
        let size = descriptor.columns.checked_mul(descriptor.rows);
        if size.map(|n| n as usize) != Some(positions.len())
            || positions.len() != self.grid.positions.len()
            || !valid_subset(grid, descriptor.columns, descriptor.rows)
        {
            return Err(CharacterError::Geometry(
                "cloak simulation and render grid do not match",
            ));
        }

        let render = descriptor.render;
        let CloakDressing {
            base,
            blend,
            emblem,
            colour: [r, g, b],
        } = self.dressing;
        let mut material = self.plug.material.clone();
        material.lit = true;
        material.two_sided = render.two_sided;
        material.address = Some(render.address);
        material.diffuse = [r, g, b, 1.0];
        material.ambient = [0.0; 4];
        material.emissive = [0.0; 4];
        material.specular_power = 0.0;
        material.alpha_source = AlphaSource::Vertex;
        material.texture2 = blend.map(|texture| texture.stage(render.blend_op));
        let textures = MaterialViews {
            first: base.cloned(),
            second: blend.map(|texture| texture.view.clone()),
        };

        let lights = render.lights.unwrap_or(DEFAULT_LIGHTS).map(|light| {
            let [r, g, b, _] = light.colour;
            Light {
                kind: LightKind::Directional {
                    direction: light.direction.into(),
                },
                diffuse: [r, g, b],
                ambient: [0.0; 3],
                specular: [0.0; 3],
            }
        });
        let sort_position = Bounds::of(positions).map_or(model.w_axis.truncate(), |bounds| {
            model.transform_point3(bounds.center().into())
        });
        let columns = descriptor.columns;
        if shadow == Some(ShadowMaskFill::Vertices) {
            let vertices: Vec<_> = grid
                .rows
                .iter()
                .flat_map(|row| {
                    grid.columns.iter().filter_map(move |column| {
                        let position = *positions.get((row * columns + column) as usize)?;
                        Some(Vertex {
                            position,
                            ..Vertex::default()
                        })
                    })
                })
                .collect();
            draws.push(PrimitiveDraw {
                geometry: Geometry::upload(gpu, vertices.into_iter(), &[])?,
                shadow_corners: None,
                material,
                base_op: None,
                textures,
                model,
                sort_position,
                lights: lights.into(),
                kind: DrawKind::Character,
            });
            return Ok(());
        }
        let emblem_bounds = emblem.and_then(|_| emblem_bounds(&descriptor.emblem_cells));
        let normals = self.simulation.normals().or(self.grid.normals.as_deref());
        let vertices = positions.iter().enumerate().map(|(i, &position)| Vertex {
            position,
            normal: attribute(normals, i, [0.0, 0.0, 1.0]),
            normal_scale: attribute(self.grid.normal_scales.as_deref(), i, 1.0),
            uv0: attribute(self.grid.uv0.as_deref(), i, [0.0; 2]),
            uv1: emblem_bounds.map_or([0.0; 2], |[left, bottom, right, top]| {
                let i = i as u32;
                let col = (i % columns) as f32;
                let row = (i / columns) as f32;
                [(col - left) / (right - left), (top - row) / (top - bottom)]
            }),
            colour: [1.0; 4],
        });
        let indices: Vec<_> = neighbours(&grid.rows)
            .flat_map(|(bottom, top)| {
                neighbours(&grid.columns)
                    .flat_map(move |(left, right)| quad(columns, left, right, bottom, top))
            })
            .collect();
        let geometry = Geometry::upload(gpu, vertices, &indices)?;
        draws.push(PrimitiveDraw {
            geometry: geometry.clone(),
            shadow_corners: None,
            material: material.clone(),
            base_op: Some(render.base_op),
            textures: textures.clone(),
            model,
            sort_position,
            lights: lights.into(),
            kind: DrawKind::Character,
        });

        if let Some(emblem) = emblem {
            let indices: Vec<_> = descriptor
                .emblem_cells
                .iter()
                .filter_map(|&[left, bottom]| {
                    let (right, top) = (left.checked_add(1)?, bottom.checked_add(1)?);
                    [(&grid.columns, left, right), (&grid.rows, bottom, top)]
                        .into_iter()
                        .all(|(axis, lo, hi)| {
                            axis.binary_search(&lo).is_ok() && axis.binary_search(&hi).is_ok()
                        })
                        .then(|| quad(columns, left, right, bottom, top))
                })
                .flatten()
                .collect();
            if !indices.is_empty() {
                let mut stage = emblem.stage(render.blend_op);
                stage.uv = Texture2Uv::Uv1;
                material.texture2 = Some(stage);
                material.depth_write = false;
                draws.push(PrimitiveDraw {
                    geometry: geometry.with_indices(gpu, &indices)?,
                    shadow_corners: None,
                    material,
                    base_op: Some(render.base_op),
                    textures: MaterialViews {
                        first: textures.first,
                        second: Some(emblem.view.clone()),
                    },
                    model,
                    sort_position,
                    lights: lights.into(),
                    kind: DrawKind::Character,
                });
            }
        }
        Ok(())
    }
}

fn emblem_bounds(cells: &[[u32; 2]]) -> Option<[f32; 4]> {
    let (&[col, row], tail) = cells.split_first()?;
    let [left, bottom, right, top] = tail.iter().fold([col, row, col, row], |bounds, &[col, row]| {
        let [left, bottom, right, top] = bounds;
        [left.min(col), bottom.min(row), right.max(col), top.max(row)]
    });
    Some([left as f32, bottom as f32, right as f32 + 1.0, top as f32 + 1.0])
}

fn valid_subset(grid: &LodGrid, columns: u32, rows: u32) -> bool {
    [(grid.columns.as_slice(), columns), (grid.rows.as_slice(), rows)]
        .into_iter()
        .all(|(axis, limit)| {
            axis.len() >= 2
                && axis.last().is_some_and(|&last| last < limit)
                && axis.is_sorted_by(|a, b| a < b)
        })
}

fn neighbours(axis: &[u32]) -> impl Iterator<Item = (u32, u32)> {
    axis.iter().copied().zip(axis.iter().copied().skip(1))
}

// All grid indices are below the validated dimensions, whose product fits in u32.
fn quad(columns: u32, left: u32, right: u32, bottom: u32, top: u32) -> [u32; 6] {
    let a = bottom * columns + left;
    let b = bottom * columns + right;
    let c = top * columns + left;
    let d = top * columns + right;
    [a, b, c, b, d, c]
}
