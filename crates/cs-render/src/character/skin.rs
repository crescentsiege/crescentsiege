use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use cs_formats::character::part::{LOD_COUNT, MAX_INFLUENCE_SETS, PartData, PartPrimitive};
use cs_formats::mesh::Bounds;
use cs_world::character_runtime::lod::part_primitives;

use crate::ColourPipeline;
use crate::material::Material;
use crate::mesh::MeshVertexLayout;
use crate::shading::{Mat4, Vec3, Vertex};
use crate::timing::FrameTimer;
use crate::{GpuDevice, wgpu};

use super::CharacterError;
use super::geometry::{
    Geometry, IndexBuffer, VertexStorage, attribute, buffer_size, character_encoder, upload,
};

const WORKGROUP_SIZE: u32 = 64;
const SOURCE_STRIDE: usize = Vertex::LAYOUT.array_stride as usize + 12;
const INFLUENCE_STRIDE: usize = 8;
const MATRIX_STRIDE: usize = 64;
const GROUP_STRIDE: usize = 5 * size_of::<u32>();

/// Immutable GPU input for a decoded character part. Share it across instances.
#[derive(Debug)]
pub struct GpuCharacterPart {
    pub(super) device: wgpu::Device,
    lods: [Vec<SkinPrimitive>; LOD_COUNT],
    joint_count: usize,
    materials: Vec<Material>,
}

impl GpuCharacterPart {
    /// Uploads the drawable primitives of every LOD. Call [PartData::check_skeleton] before
    /// uploading assets whose joint order has not been matched against the instance skeleton.
    pub fn new(gpu: &GpuDevice, part: &PartData) -> Result<Self, CharacterError> {
        Self::with_colour_pipeline(gpu, part, ColourPipeline::Gamma)
    }

    pub fn with_colour_pipeline(
        gpu: &GpuDevice,
        part: &PartData,
        colour_pipeline: ColourPipeline,
    ) -> Result<Self, CharacterError> {
        gpu.check_health()?;
        let mut lods = std::array::from_fn(|_| Vec::new());
        for (lod, primitives) in lods.iter_mut().enumerate() {
            let mut remaining = part.shadow_corners.and_then(|counts| counts.get(lod).copied());
            for primitive in part_primitives(part, lod) {
                if part.materials.get(primitive.material).is_none() {
                    return Err(CharacterError::Geometry("part material index out of range"));
                }
                let mut uploaded = SkinPrimitive::new(gpu, part, primitive, colour_pipeline)?;
                uploaded.shadow_corners = take_shadow_corners(&mut remaining, uploaded.shadow_corners);
                primitives.push(uploaded);
            }
        }
        gpu.check_health()?;
        Ok(Self {
            device: gpu.device().clone(),
            lods,
            joint_count: part.joints.len(),
            materials: part.materials.clone(),
        })
    }

    /// Authored materials in their part-local index order.
    pub fn materials(&self) -> &[Material] {
        &self.materials
    }

    /// The GPU memory its primitives' source vertex, influence and index buffers were allocated with, every LOD's
    /// (ENG-060). Each instance's skinned output buffers belong to the instance and are not counted.
    pub fn gpu_bytes(&self) -> u64 {
        self.lods
            .iter()
            .flatten()
            .map(|primitive| {
                primitive.source.size()
                    + primitive.influences.size()
                    + primitive.indices.as_ref().map_or(0, IndexBuffer::bytes)
            })
            .sum()
    }

    pub(super) fn primitives(
        &self,
        lod: usize,
        palette: &[Mat4],
    ) -> Result<&[SkinPrimitive], CharacterError> {
        let primitives = self.lods.get(lod).map_or(&[][..], Vec::as_slice);
        if !primitives.is_empty() && palette.len() < self.joint_count {
            return Err(CharacterError::Palette {
                expected: self.joint_count,
                actual: palette.len(),
            });
        }
        Ok(primitives)
    }
}

fn take_shadow_corners(remaining: &mut Option<u32>, corners: u32) -> u32 {
    let Some(remaining) = remaining else {
        return corners;
    };
    let count = (*remaining).min(corners);
    *remaining -= count;
    count
}

fn skin_vertices(primitive: &PartPrimitive, colour_pipeline: ColourPipeline) -> impl Iterator<Item = Vertex> {
    primitive
        .positions
        .iter()
        .copied()
        .enumerate()
        .map(move |(index, position)| Vertex {
            position,
            normal: attribute(primitive.normals.as_deref(), index, [0.0, 0.0, 1.0]),
            normal_scale: attribute(primitive.normal_scales.as_deref(), index, 1.0),
            uv0: attribute(primitive.uv0.as_deref(), index, [0.0; 2]),
            uv1: attribute(primitive.uv1.as_deref(), index, [0.0; 2]),
            colour: colour_pipeline.decode_rgba(attribute(primitive.colors.as_deref(), index, [1.0; 4])),
        })
}

#[derive(Debug)]
pub(super) struct SkinPrimitive {
    pub source: wgpu::Buffer,
    influences: wgpu::Buffer,
    indices: Option<IndexBuffer>,
    vertex_count: u32,
    pub material: usize,
    pub centre: Vec3,
    pub shadow_corners: u32,
}

impl SkinPrimitive {
    fn new(
        gpu: &GpuDevice,
        part: &PartData,
        primitive: &PartPrimitive,
        colour_pipeline: ColourPipeline,
    ) -> Result<Self, CharacterError> {
        let count = primitive.positions.len();
        let vertex_count = u32::try_from(count).map_err(|_| CharacterError::BufferSize)?;
        if vertex_count.div_ceil(WORKGROUP_SIZE) > gpu.device().limits().max_compute_workgroups_per_dimension
        {
            return Err(CharacterError::BufferSize);
        }
        buffer_size(gpu, count, MeshVertexLayout::STRIDE, true)?;
        let source_size = buffer_size(gpu, count, SOURCE_STRIDE, true)?;

        if !(1..=MAX_INFLUENCE_SETS).contains(&primitive.joints.len())
            || primitive.joints.len() != primitive.weights.len()
            || primitive.joints.iter().any(|set| set.len() != count)
            || primitive.weights.iter().any(|set| set.len() != count)
        {
            return Err(CharacterError::Geometry("invalid part influence sets"));
        }
        if primitive
            .joints
            .iter()
            .flatten()
            .flatten()
            .any(|&j| usize::from(j) >= part.joints.len())
            || primitive
                .weights
                .iter()
                .flatten()
                .flatten()
                .any(|&w| !w.is_finite() || w < 0.0)
        {
            return Err(CharacterError::Geometry("invalid part joint index or weight"));
        }

        let influence_count = primitive
            .weights
            .iter()
            .flatten()
            .flatten()
            .filter(|&&w| w != 0.0)
            .count();
        // WGSL runtime arrays must have space for at least one element.
        let influence_size = buffer_size(gpu, influence_count.max(1), INFLUENCE_STRIDE, true)?;
        let mut influences = Vec::with_capacity(influence_size);
        let mut source = Vec::with_capacity(source_size);
        for (i, vertex) in skin_vertices(primitive, colour_pipeline).enumerate() {
            let first = (influences.len() / INFLUENCE_STRIDE) as u32;
            for (joint, weight) in primitive.influences(i) {
                influences.extend(u32::from(joint).to_le_bytes());
                influences.extend(weight.to_le_bytes());
            }
            let end = (influences.len() / INFLUENCE_STRIDE) as u32;
            source.extend(vertex.to_bytes());
            source.extend(
                [first, end, u32::from(part.static_normals)]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
        }
        influences.resize(influence_size, 0);
        Ok(Self {
            source: upload(
                gpu,
                "character source vertices",
                &source,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            ),
            influences: upload(
                gpu,
                "character influences",
                &influences,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            ),
            indices: IndexBuffer::for_part(gpu, &primitive.indices, vertex_count)?,
            vertex_count,
            material: primitive.material,
            centre: Bounds::of(&primitive.positions).map_or(Vec3::ZERO, |b| b.center().into()),
            shadow_corners: u32::try_from(primitive.corner_count())
                .map_err(|_| CharacterError::BufferSize)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::character::part::{PartJoint, read};
    use cs_formats::mesh::Indices;

    use super::*;

    #[test]
    fn skin_colours_and_shadow_corner_limits_survive_part_loading() {
        let mut part = PartData::new(vec![PartJoint {
            name: None,
            parent: None,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
        }]);
        part.materials.push(Material::default());
        let mut triangle = PartPrimitive::new(
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            vec![[0; 4]; 3],
            vec![[1.0, 0.0, 0.0, 0.0]; 3],
            0,
        );
        let plain = triangle.clone();
        let authored = [0.5, 0.04, 1.0, 0.25];
        triangle.colors = Some(vec![authored; 3]);
        triangle.indices = Indices::U16(vec![0, 1, 2, 2, 1, 0]);
        part.lods[2] = Some(vec![triangle, plain.clone(), plain]);

        for (limits, expected) in [(Some([0, 0, 7, 0]), [6, 1, 0]), (None, [6, 3, 3])] {
            part.shadow_corners = limits;
            let decoded = read(&part.to_glb().unwrap()).unwrap();
            let mut remaining = decoded.shadow_corners.map(|counts| counts[2]);
            let mut primitives = part_primitives(&decoded, 2);
            let coloured = primitives.next().unwrap();
            assert_eq!(
                skin_vertices(coloured, ColourPipeline::Gamma)
                    .nth(1)
                    .unwrap()
                    .colour,
                authored
            );
            let linear = skin_vertices(coloured, ColourPipeline::Linear).nth(1).unwrap();
            assert_eq!(linear.position, [1.0, 0.0, 0.0]);
            assert!((linear.colour[0] - 0.214_041_14).abs() < 1e-7);
            assert!((linear.colour[1] - 0.003_095_975).abs() < 1e-7);
            assert_eq!(linear.colour[2..], [1.0, 0.25]);
            assert_eq!(
                skin_vertices(primitives.next().unwrap(), ColourPipeline::Linear)
                    .next()
                    .unwrap()
                    .colour,
                [1.0; 4]
            );
            let corners: Vec<_> = part_primitives(&decoded, 2)
                .map(|primitive| take_shadow_corners(&mut remaining, primitive.corner_count() as u32))
                .collect();
            assert_eq!(corners, expected);
        }
    }
}

#[derive(Debug)]
pub(super) struct Skinner {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
}

impl Skinner {
    pub fn new(gpu: &GpuDevice) -> Result<Self, CharacterError> {
        let device = gpu.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("character skinning"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/character_skin.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("character skinning"),
            layout: None,
            module: &shader,
            entry_point: Some("skin"),
            compilation_options: Default::default(),
            cache: None,
        });
        gpu.check_health()?;
        let layout = pipeline.get_bind_group_layout(0);
        Ok(Self { pipeline, layout })
    }
}

/// Each chunk owns a vertex output buffer and fits all storage bindings on the device.
/// A workgroup handles consecutive vertices of one primitive and one pose.
#[derive(Debug, Default)]
struct SkinChunk {
    sources: HashMap<wgpu::Buffer, SourceRange>,
    source_bytes: u64,
    influence_bytes: u64,
    palettes: Vec<u8>,
    last_palette: Option<(usize, u32)>,
    groups: Vec<u8>,
    vertex_count: u32,
    output: Arc<OnceLock<wgpu::Buffer>>,
}

#[derive(Debug)]
struct SourceRange {
    influences: wgpu::Buffer,
    source_offset: u64,
    influence_offset: u64,
}

impl SkinChunk {
    fn add(
        &mut self,
        limits: &wgpu::Limits,
        primitive: &SkinPrimitive,
        pose_index: usize,
        matrices: &[Mat4],
    ) -> Option<Geometry> {
        let limit = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let is_new_source = !self.sources.contains_key(&primitive.source);
        let source_end = self.source_bytes + u64::from(is_new_source) * primitive.source.size();
        let influence_end = self.influence_bytes + u64::from(is_new_source) * primitive.influences.size();
        let existing_palette = self.last_palette.filter(|(index, _)| *index == pose_index);
        let palette_end = self.palettes.len() as u64
            + u64::from(existing_palette.is_none()) * matrices.len() as u64 * MATRIX_STRIDE as u64;
        let vertex_end = self.vertex_count.checked_add(primitive.vertex_count)?;
        let output_end = u64::from(vertex_end) * MeshVertexLayout::STRIDE as u64;
        let groups = primitive.vertex_count.div_ceil(WORKGROUP_SIZE);
        let group_count = self.groups.len() / GROUP_STRIDE + groups as usize;
        if [
            source_end,
            influence_end,
            palette_end,
            output_end,
            (group_count * GROUP_STRIDE) as u64,
        ]
        .into_iter()
        .any(|size| size > limit)
            || group_count > limits.max_compute_workgroups_per_dimension as usize
        {
            return None;
        }

        let source = self
            .sources
            .entry(primitive.source.clone())
            .or_insert_with(|| SourceRange {
                influences: primitive.influences.clone(),
                source_offset: self.source_bytes,
                influence_offset: self.influence_bytes,
            });
        self.source_bytes = source_end;
        self.influence_bytes = influence_end;
        let palette = if let Some((_, offset)) = existing_palette {
            offset
        } else {
            let offset = (self.palettes.len() / MATRIX_STRIDE) as u32;
            for matrix in matrices {
                self.palettes
                    .extend_from_slice(matrix.to_cols_array().map(f32::to_le_bytes).as_flattened());
            }
            self.last_palette = Some((pose_index, offset));
            offset
        };

        let source_start = (source.source_offset / SOURCE_STRIDE as u64) as u32;
        let influences = (source.influence_offset / INFLUENCE_STRIDE as u64) as u32;
        for group in 0..groups {
            let first = group * WORKGROUP_SIZE;
            let count = (primitive.vertex_count - first).min(WORKGROUP_SIZE);
            self.groups.extend_from_slice(
                [
                    source_start + first,
                    influences,
                    palette,
                    self.vertex_count + first,
                    count,
                ]
                .map(u32::to_le_bytes)
                .as_flattened(),
            );
        }

        let geometry = Geometry {
            vertices: VertexStorage::Skinned(self.output.clone()),
            first_vertex: self.vertex_count,
            vertex_count: primitive.vertex_count,
            indices: primitive.indices.clone(),
        };
        self.vertex_count = vertex_end;
        Some(geometry)
    }

    fn upload(
        self,
        gpu: &GpuDevice,
        encoder: &mut wgpu::CommandEncoder,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<(wgpu::BindGroup, u32), CharacterError> {
        let device = gpu.device();
        let make_buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let input_usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let (source, influences) = if self.sources.len() == 1 {
            let (source, range) = self
                .sources
                .into_iter()
                .next()
                .ok_or(CharacterError::BufferSize)?;
            (source, range.influences)
        } else {
            let source = make_buffer("batched source vertices", self.source_bytes, input_usage);
            let influences = make_buffer("batched influences", self.influence_bytes, input_usage);
            for (vertices, range) in self.sources {
                encoder.copy_buffer_to_buffer(&vertices, 0, &source, range.source_offset, vertices.size());
                encoder.copy_buffer_to_buffer(
                    &range.influences,
                    0,
                    &influences,
                    range.influence_offset,
                    range.influences.size(),
                );
            }
            (source, influences)
        };
        let palettes = upload(
            gpu,
            "batched joint palettes",
            &self.palettes,
            wgpu::BufferUsages::STORAGE,
        );
        let groups = upload(
            gpu,
            "skinning workgroups",
            &self.groups,
            wgpu::BufferUsages::STORAGE,
        );
        let output = make_buffer(
            "batched skinned vertices",
            u64::from(self.vertex_count) * MeshVertexLayout::STRIDE as u64,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_SRC,
        );
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("batched skinning"),
            layout,
            entries: &[&source, &influences, &palettes, &output, &groups]
                .into_iter()
                .enumerate()
                .map(|(binding, buffer)| wgpu::BindGroupEntry {
                    binding: binding as u32,
                    resource: buffer.as_entire_binding(),
                })
                .collect::<Vec<_>>(),
        });
        self.output
            .set(output)
            .map_err(|_| CharacterError::Geometry("skinning already submitted"))?;
        Ok((bindings, (self.groups.len() / GROUP_STRIDE) as u32))
    }
}

#[derive(Debug, Default)]
pub(super) struct SkinWork {
    chunks: Vec<SkinChunk>,
    timestamps: Option<(wgpu::QuerySet, Option<u32>, Option<u32>)>,
}

impl SkinWork {
    pub fn queue(
        &mut self,
        gpu: &GpuDevice,
        primitive: &SkinPrimitive,
        pose_index: usize,
        matrices: &[Mat4],
        timer: &mut Option<&mut FrameTimer>,
    ) -> Result<Geometry, CharacterError> {
        let limits = gpu.device().limits();
        if let Some(geometry) = self
            .chunks
            .last_mut()
            .and_then(|last| last.add(&limits, primitive, pose_index, matrices))
        {
            return Ok(geometry);
        }
        let mut chunk = SkinChunk::default();
        let start = timer.as_ref().map(|_| Instant::now());
        let geometry = chunk
            .add(&limits, primitive, pose_index, matrices)
            .ok_or(CharacterError::BufferSize)?;
        if let (true, Some(timer), Some(start)) = (self.chunks.is_empty(), timer.as_deref_mut(), start) {
            self.timestamps = timer.skin_writes().map(|writes| {
                (
                    writes.query_set.clone(),
                    writes.beginning_of_pass_write_index,
                    writes.end_of_pass_write_index,
                )
            });
            timer.skin(start);
        }
        self.chunks.push(chunk);
        Ok(geometry)
    }

    pub fn submit(
        self,
        gpu: &GpuDevice,
        skinner: &Skinner,
        timer: Option<&mut FrameTimer>,
    ) -> Result<(), CharacterError> {
        if self.chunks.is_empty() {
            return Ok(());
        }
        let start = timer.as_ref().map(|_| Instant::now());
        let mut encoder = character_encoder(gpu, "character frame skinning");
        let batches = self
            .chunks
            .into_iter()
            .map(|chunk| chunk.upload(gpu, &mut encoder, &skinner.layout))
            .collect::<Result<Vec<_>, _>>()?;
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("batched character skinning"),
                timestamp_writes: timer.as_deref().and_then(FrameTimer::skin_writes).or_else(|| {
                    self.timestamps
                        .as_ref()
                        .map(|(query_set, begin, end)| wgpu::ComputePassTimestampWrites {
                            query_set,
                            beginning_of_pass_write_index: *begin,
                            end_of_pass_write_index: *end,
                        })
                }),
            });
            pass.set_pipeline(&skinner.pipeline);
            for (bindings, groups) in batches {
                pass.set_bind_group(0, &bindings, &[]);
                pass.dispatch_workgroups(groups, 1, 1);
            }
        }
        if let (Some(timer), Some(start)) = (timer, start) {
            timer.skin(start);
        }
        gpu.queue().submit([encoder.finish()]);
        Ok(())
    }
}
