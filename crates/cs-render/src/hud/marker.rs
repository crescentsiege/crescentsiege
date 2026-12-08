//! World-space target shape and the ground-conforming ring (HUD-059, HUD-060).

use std::time::Duration;

use cs_formats::{
    mesh::Material,
    shape::{ShapeAsset, Transform},
};
use cs_profile::engine::hud::{MarkerClass, RingGround};
use glam::{Mat4, Vec3, Vec3Swizzles};
use wgpu::util::DeviceExt as _;

use crate::{
    ColourPipeline, GpuDevice, RenderError, TextureCache,
    material::{MaterialClock, MaterialTextures, MaterialViews},
    mesh::{MeshHandle, MeshLoadError, MeshVertexLayout, pack_vertices},
    passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw},
};

#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub position: Vec3,
    pub scale: Vec3,
    pub lift: f32,
    pub ring_ground: RingGround,
}

impl Placement {
    pub fn character(position: Vec3, radius: f32, height: f32, class: MarkerClass) -> Self {
        Self {
            position,
            scale: Vec3::new(radius * class.width, height * class.height, radius * class.width),
            lift: class.lift,
            ring_ground: class.ring_ground,
        }
    }

    pub fn object(position: Vec3, bounds_size: Vec3) -> Self {
        let width = bounds_size.xz().length();
        Self {
            position,
            scale: Vec3::new(width, bounds_size.y, width),
            lift: 0.1,
            ring_ground: RingGround::Vertex,
        }
    }

    fn ring_vertex(self, local: Vec3, centre: Option<f32>, ground: &impl Fn(Vec3) -> Option<f32>) -> Vec3 {
        let mut vertex = self.position + self.scale * local;
        let sample = self.position + Vec3::new(local.x, 0.0, local.z) * self.scale.y;
        let height = match self.ring_ground {
            RingGround::Centre => centre,
            RingGround::Vertex => ground(sample),
        };
        vertex.y = height.unwrap_or(self.position.y) + self.lift;
        vertex
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MarkerError {
    #[error(transparent)]
    Asset(#[from] cs_pack_core::AssetIdError),
    #[error(transparent)]
    Pose(#[from] cs_formats::shape::EvaluationError),
    #[error(transparent)]
    Buffer(#[from] MeshLoadError),
}

#[derive(Debug)]
pub struct Marker {
    shape: ShapeAsset,
    mesh: MeshHandle,
    materials: Vec<MaterialTextures>,
    colour_pipeline: ColourPipeline,
}

impl Marker {
    pub fn new(
        shape: ShapeAsset,
        mesh: MeshHandle,
        textures: &mut TextureCache,
    ) -> Result<Self, MarkerError> {
        let materials = shape
            .mesh_asset()
            .materials()
            .iter()
            .map(|material| MaterialTextures::load(material, textures))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            shape,
            mesh,
            materials,
            colour_pipeline: textures.config().color_pipeline,
        })
    }

    pub fn prepare(
        &self,
        gpu: &GpuDevice,
        placement: Placement,
        ring_part: usize,
        age: Duration,
        camera: Vec3,
        ground: impl Fn(Vec3) -> Option<f32>,
    ) -> Result<PreparedMarker<'_>, MarkerError> {
        let mut result = PreparedMarker { parts: Vec::new() };
        let Some(mesh) = self.mesh.asset() else {
            return Ok(result);
        };
        let pose = self.shape.evaluate(
            age.as_secs_f64(),
            Transform::default(),
            (camera - placement.position).to_array(),
            |_| 0.0,
        )?;
        let source = self.shape.mesh_asset();
        for (index, (part, pose)) in self.shape.parts().iter().zip(pose.parts()).enumerate() {
            let Some(((cpu, gpu_mesh), material)) = source
                .meshes()
                .get(part.mesh)
                .zip(mesh.meshes.get(part.mesh))
                .zip(mesh.materials.get(part.material))
            else {
                continue;
            };
            let ring = index == ring_part
                && cpu
                    .primitives
                    .iter()
                    .map(|primitive| primitive.positions.len())
                    .sum::<usize>()
                    == 4;
            let centre = if ring && placement.ring_ground == RingGround::Centre {
                ground(placement.position)
            } else {
                None
            };
            let textures =
                self.materials
                    .get(part.material)
                    .map_or_else(MaterialViews::default, |textures| {
                        let mut clock = MaterialClock::default();
                        clock.advance(age, textures);
                        textures.views(&clock)
                    });
            let local_model = glam::DMat4::from_cols_array_2d(&pose.matrix.columns()).as_mat4();
            let model = Mat4::from_scale_rotation_translation(
                placement.scale,
                glam::Quat::IDENTITY,
                placement.position,
            ) * local_model;
            for (cpu, primitive) in cpu.primitives.iter().zip(&gpu_mesh.primitives) {
                let draw = primitive.draw();
                let range = draw.indices.map_or(DrawRange::Vertices(draw.vertices), |index| {
                    DrawRange::Indices(IndexDraw {
                        buffer: index.buffer.slice(..),
                        format: index.format,
                        range: index.range,
                        base_vertex: 0,
                    })
                });
                let mut prepared = Part {
                    vertices: draw.vertex_buffer,
                    ring: None,
                    range,
                    material,
                    textures: textures.clone(),
                    model,
                    position: model.transform_point3(cpu.bounds.center().into()),
                };
                if ring {
                    let bytes = (cpu.positions.len() * MeshVertexLayout::STRIDE) as u64;
                    let max = gpu.device().limits().max_buffer_size;
                    if bytes > max {
                        return Err(MeshLoadError::BufferSize { bytes, max }.into());
                    }
                    let mut cpu = cpu.clone();
                    for position in &mut cpu.positions {
                        let local = local_model.transform_point3(Vec3::from(*position));
                        *position = placement.ring_vertex(local, centre, &ground).to_array();
                    }
                    let vertices = pack_vertices(&cpu, self.colour_pipeline);
                    prepared.ring = Some(gpu.device().create_buffer_init(
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("target ground ring"),
                            contents: &vertices,
                            usage: wgpu::BufferUsages::VERTEX,
                        },
                    ));
                    prepared.model = Mat4::IDENTITY;
                }
                result.parts.push(prepared);
            }
        }
        Ok(result)
    }
}

#[derive(Debug)]
pub struct PreparedMarker<'a> {
    parts: Vec<Part<'a>>,
}

#[derive(Debug)]
struct Part<'a> {
    vertices: &'a wgpu::Buffer,
    ring: Option<wgpu::Buffer>,
    range: DrawRange<'a>,
    material: &'a Material,
    textures: MaterialViews,
    model: Mat4,
    position: Vec3,
}

impl PreparedMarker<'_> {
    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>) -> Result<(), RenderError> {
        self.submit_ordered(frame, false)
    }

    pub fn submit_ordered<'a>(
        &'a self,
        frame: &mut ClassicFrame<'a>,
        after_characters: bool,
    ) -> Result<(), RenderError> {
        for part in &self.parts {
            frame.submit_target_marker(
                Draw {
                    vertices: part.ring.as_ref().unwrap_or(part.vertices).slice(..),
                    range: part.range.clone(),
                    material: part.material,
                    textures: &part.textures,
                    model: part.model,
                    sort_position: part.position,
                    lights: &[],
                    kind: DrawKind::WorldUi,
                },
                after_characters,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_hud_06_marker_scale_and_q342_ground_samples() {
        let position = Vec3::new(4.0, 5.0, 6.0);
        let class = MarkerClass {
            width: 2.0,
            height: 1.5,
            lift: 0.2,
            ring_ground: RingGround::Vertex,
        };
        let marker = Placement::character(position, 0.6, 2.0, class);
        assert_eq!(marker.scale, Vec3::new(1.2, 3.0, 1.2));
        assert_eq!(
            Placement::object(position, Vec3::new(3.0, 2.0, 4.0)).scale,
            Vec3::new(5.0, 2.0, 5.0)
        );
        let ground = |point: Vec3| Some(point.x * 0.25 + point.z * 0.5);
        let centre_height = ground(position);
        let centre_marker = Placement {
            ring_ground: RingGround::Centre,
            ..marker
        };
        for [x, z] in [[1.0, 1.0], [-1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]] {
            let local = Vec3::new(x, 0.0, z);
            let vertex = marker.ring_vertex(local, None, &ground);
            let expected = (4.0 + x * 3.0) * 0.25 + (6.0 + z * 3.0) * 0.5 + 0.2;
            assert!((vertex.y - expected).abs() < 1e-4);
            assert_eq!([vertex.x, vertex.z], [4.0 + x * 1.2, 6.0 + z * 1.2]);
            assert!((centre_marker.ring_vertex(local, centre_height, &ground).y - 4.2).abs() < 1e-4);
        }
        let edge = |point: Vec3| (point.x <= 6.0).then(|| ground(point)).flatten();
        let outside = Vec3::new(1.0, 2.0, 1.0);
        assert!((marker.ring_vertex(outside, None, &edge).y - 5.2).abs() < 1e-4);
        assert!((centre_marker.ring_vertex(outside, None, &edge).y - 5.2).abs() < 1e-4);
    }
}
