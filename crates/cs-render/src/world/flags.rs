//! Flag culling, cloth uploads and classic draws (WRN-055/056).

use std::time::Duration;

use cs_formats::{
    mesh::{Blend, BlendFactor, ColourOp, Filter},
    zone::{Flag, Zone},
};
use cs_profile::{
    Profile,
    engine::zone::{
        DEFAULT_FLAG_CULL_FAR, DEFAULT_FLAG_CULL_RADIUS, FLAG_CULL_FAR, FLAG_CULL_RADIUS, FLAG_PASS,
    },
};
use cs_world::zone::{EmblemSlots, FlagCloth, FlagTexture, FrameError};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt as _;

use crate::{
    GpuDevice, RenderError,
    material::{Material, MaterialTexture, MaterialViews},
    mesh::MeshVertexLayout,
    passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw},
    shading::{Camera, Vertex},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FlagPass {
    #[default]
    Sorted,
    Objects,
}

#[derive(Debug, Clone, Copy)]
pub struct FlagSettings {
    pub cull_far: f64,
    pub cull_radius: f64,
    pub pass: FlagPass,
}

impl Default for FlagSettings {
    fn default() -> Self {
        Self {
            cull_far: DEFAULT_FLAG_CULL_FAR,
            cull_radius: DEFAULT_FLAG_CULL_RADIUS,
            pass: FlagPass::Sorted,
        }
    }
}

impl FlagSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            cull_far: profile.float(FLAG_CULL_FAR).unwrap_or(DEFAULT_FLAG_CULL_FAR),
            cull_radius: profile
                .float(FLAG_CULL_RADIUS)
                .unwrap_or(DEFAULT_FLAG_CULL_RADIUS),
            pass: if profile.str(FLAG_PASS) == Some("objects") {
                FlagPass::Objects
            } else {
                FlagPass::Sorted
            },
        }
    }

    /// Both limits are inclusive. The radius uses the sum of the transformed basis vectors.
    pub fn visible(self, camera: Camera, world: Mat4) -> bool {
        let position = world.w_axis.truncate();
        if camera.eye.as_dvec3().distance(position.as_dvec3()) > self.cull_far * f64::from(camera.far) {
            return false;
        }
        let basis_sum = [world.x_axis, world.y_axis, world.z_axis]
            .into_iter()
            .map(|basis| basis.truncate().as_dvec3())
            .sum::<glam::DVec3>();
        camera.sphere_visible(position, (self.cull_radius * basis_sum.length()) as f32)
    }
}

#[derive(Debug)]
struct ClothDraw<'a> {
    flag: &'a Flag,
    cloth: FlagCloth<'a>,
    model: Mat4,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    textures: Option<MaterialViews>,
}

impl<'a> ClothDraw<'a> {
    fn new(device: &wgpu::Device, flag: &'a Flag) -> Self {
        let cloth = FlagCloth::new(flag);
        let contents = cloth
            .indices()
            .iter()
            .flat_map(|index| index.to_le_bytes())
            .collect::<Vec<_>>();
        let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("flag indices"),
            contents: &contents,
            usage: wgpu::BufferUsages::INDEX,
        });
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("flag vertices"),
            contents: &vertex_bytes(&cloth),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        Self {
            flag,
            model: cloth.world_matrix(),
            cloth,
            vertices,
            indices,
            textures: None,
        }
    }
}

/// Flag render state in file order. Uses the classic renderer's shared mesh vertex layout.
#[derive(Debug)]
pub struct ZoneFlags<'a> {
    flags: Vec<ClothDraw<'a>>,
    emblems: EmblemSlots,
    material: Material,
    pass: FlagPass,
}

impl<'a> ZoneFlags<'a> {
    /// Construct from a validated zone.
    pub fn new(gpu: &GpuDevice, zone: &'a Zone) -> Self {
        let mut material = Material::default();
        material.ambient = [0.5, 0.5, 0.5, 1.0];
        material.colour_op = ColourOp::Texture;
        material.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };
        material.two_sided = true;
        material.fog = false;
        material.filter = Some(Filter::Linear);
        Self {
            flags: zone
                .flags
                .iter()
                .map(|flag| ClothDraw::new(gpu.device(), flag))
                .collect(),
            emblems: EmblemSlots::default(),
            material,
            pass: FlagPass::default(),
        }
    }

    pub fn emblems_mut(&mut self) -> &mut EmblemSlots {
        &mut self.emblems
    }

    /// Update visible cloth and resolve its selected 2D textures. A pending or missing image
    /// can be returned as `None` to draw the lit cloth (REN-024).
    pub fn prepare(
        &mut self,
        gpu: &GpuDevice,
        camera: Camera,
        elapsed: Duration,
        settings: FlagSettings,
        mut texture_view: impl FnMut(&str) -> Option<MaterialTexture>,
    ) -> Result<(), FrameError> {
        self.pass = settings.pass;
        for draw in &mut self.flags {
            draw.textures = None;
            if !settings.visible(camera, draw.model) {
                continue;
            }
            let first = match self.emblems.texture(draw.flag) {
                FlagTexture::Hidden => continue,
                FlagTexture::Untextured => None,
                FlagTexture::Texture(id) => texture_view(id),
            };
            if !draw.flag.is_static && !elapsed.is_zero() {
                draw.cloth.advance(elapsed.as_secs_f64(), false)?;
                gpu.queue()
                    .write_buffer(&draw.vertices, 0, &vertex_bytes(&draw.cloth));
            }
            draw.textures = Some(MaterialViews { first, second: None });
        }
        Ok(())
    }

    pub fn drawable_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.flags
            .iter()
            .enumerate()
            .filter_map(|(i, flag)| flag.textures.is_some().then_some(i))
    }

    /// Visits the visible cloth triangles in world space.
    pub fn for_each_triangle(&self, mut emit: impl FnMut([Vec3; 3])) {
        for draw in self.flags.iter().filter(|draw| draw.textures.is_some()) {
            for triangle in draw.cloth.indices().as_chunks::<3>().0 {
                super::debug::indexed_triangle(
                    triangle.map(usize::from),
                    |i| {
                        draw.cloth
                            .vertices()
                            .get(i)
                            .map(|vertex| draw.model.transform_point3(vertex.position.into()))
                    },
                    &mut emit,
                );
            }
        }
    }

    pub fn submit<'frame>(&'frame self, frame: &mut ClassicFrame<'frame>) -> Result<(), RenderError> {
        for flag in &self.flags {
            let Some(textures) = &flag.textures else { continue };
            let draw = Draw {
                vertices: flag.vertices.slice(..),
                range: DrawRange::Indices(IndexDraw {
                    buffer: flag.indices.slice(..),
                    format: wgpu::IndexFormat::Uint16,
                    range: 0..flag.cloth.indices().len() as u32,
                    base_vertex: 0,
                }),
                material: &self.material,
                textures,
                model: flag.model,
                sort_position: Vec3::from_array(flag.flag.position),
                lights: &[],
                kind: DrawKind::Shape,
            };
            match self.pass {
                FlagPass::Sorted => frame.submit(draw)?,
                FlagPass::Objects => frame.submit_object_flag(draw)?,
            }
        }
        Ok(())
    }
}

fn vertex_bytes(cloth: &FlagCloth<'_>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(cloth.vertices().len() * MeshVertexLayout::STRIDE);
    for vertex in cloth.vertices() {
        let classic = Vertex {
            position: vertex.position,
            normal: vertex.normal,
            uv0: vertex.uv,
            ..Vertex::default()
        }
        .to_bytes();
        bytes.extend(classic);
        // The shared mesh layout also has joints and weights, which cloth does not use.
        bytes.extend([0; MeshVertexLayout::STRIDE - Vertex::LAYOUT.array_stride as usize]);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    // WRN-055: beyond cull_far × far, or a radius cull_radius × |b0 + b1 + b2| sphere outside the frustum.
    #[test]
    fn wrn_055_flags_cull_by_far_fraction_and_scaled_basis_radius() {
        let camera = Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.23, 1.0, 0.1, 90.0).unwrap();
        let settings = FlagSettings {
            cull_far: 0.5,
            cull_radius: 2.0,
            pass: FlagPass::Sorted,
        };
        let at = |scale: Vec3, position: Vec3| {
            Mat4::from_scale_rotation_translation(scale, Default::default(), position)
        };
        // The distance limit is inclusive and ignores the radius.
        assert!(settings.visible(camera, at(Vec3::ONE, Vec3::new(0.0, 0.0, -45.0))));
        assert!(!settings.visible(camera, at(Vec3::splat(100.0), Vec3::new(0.0, 0.0, -45.1))));
        // Behind the camera: a unit basis gives radius 2·√3, too small; a scale of 4 gives 8·√3.
        let behind = Vec3::new(0.0, 0.0, 10.0);
        assert!(!settings.visible(camera, at(Vec3::ONE, behind)));
        assert!(settings.visible(camera, at(Vec3::splat(4.0), behind)));
        // The basis vectors are summed before their length is taken: (1, 2, 3) gives |b| = √14.
        let side = Vec3::new(-20.0, 0.0, 4.0);
        let sum = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(
            settings.visible(camera, at(sum, side)),
            camera.sphere_visible(side, 2.0 * sum.length())
        );
        let profile = FlagSettings::default();
        assert_eq!(
            (profile.cull_far, profile.cull_radius),
            (DEFAULT_FLAG_CULL_FAR, DEFAULT_FLAG_CULL_RADIUS)
        );
    }
}
