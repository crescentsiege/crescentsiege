use std::ops::Range;
use std::sync::{Arc, OnceLock};

use cs_formats::mesh::Indices;
use wgpu::util::DeviceExt as _;

use crate::mesh::{IndexDraw, MeshDraw, MeshVertexLayout};
use crate::shading::Vertex;
use crate::{GpuDevice, wgpu};

use super::CharacterError;

#[derive(Debug, Clone)]
pub(super) struct Geometry {
    pub vertices: VertexStorage,
    pub first_vertex: u32,
    pub vertex_count: u32,
    pub indices: Option<IndexBuffer>,
}

#[derive(Debug, Clone)]
pub(super) enum VertexStorage {
    Uploaded(wgpu::Buffer),
    Skinned(Arc<OnceLock<wgpu::Buffer>>),
}

#[derive(Debug, Clone)]
pub(super) struct IndexBuffer {
    buffer: wgpu::Buffer,
    format: wgpu::IndexFormat,
    count: u32,
}

impl Geometry {
    pub fn vertex_buffer(&self) -> Option<(&wgpu::Buffer, Range<u64>)> {
        let buffer = match &self.vertices {
            VertexStorage::Uploaded(buffer) => buffer,
            VertexStorage::Skinned(buffer) => buffer.get()?,
        };
        let stride = MeshVertexLayout::STRIDE as u64;
        let start = u64::from(self.first_vertex) * stride;
        let end = start + u64::from(self.vertex_count) * stride;
        Some((buffer, start..end))
    }

    pub fn indices(&self) -> Option<IndexDraw<'_>> {
        self.indices.as_ref().map(|indices| IndexDraw {
            buffer: &indices.buffer,
            format: indices.format,
            range: 0..indices.count,
        })
    }

    pub fn from_mesh(draw: &MeshDraw<'_>) -> Self {
        // MeshCache and ProgressiveInstance both expose ranges starting at zero.
        Self {
            vertices: VertexStorage::Uploaded(draw.vertex_buffer.clone()),
            first_vertex: 0,
            vertex_count: draw.vertices.end,
            indices: draw.indices.as_ref().map(|indices| IndexBuffer {
                buffer: indices.buffer.clone(),
                format: indices.format,
                count: indices.range.end,
            }),
        }
    }

    pub fn snapshot(
        gpu: &GpuDevice,
        encoder: &mut Option<wgpu::CommandEncoder>,
        draw: &MeshDraw<'_>,
    ) -> Self {
        let mut geometry = Self::from_mesh(draw);
        if let Some(indices) = &mut geometry.indices
            && indices.count != 0
        {
            let width = match indices.format {
                wgpu::IndexFormat::Uint16 => 2,
                wgpu::IndexFormat::Uint32 => 4,
            };
            let size = (u64::from(indices.count) * width).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
            let frozen = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("character plug indices"),
                size,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            encoder
                .get_or_insert_with(|| character_encoder(gpu, "character plug snapshot"))
                .copy_buffer_to_buffer(&indices.buffer, 0, &frozen, 0, size);
            indices.buffer = frozen;
        }
        geometry
    }

    pub fn upload(
        gpu: &GpuDevice,
        vertices: impl ExactSizeIterator<Item = Vertex>,
        indices: &[u32],
    ) -> Result<Self, CharacterError> {
        let mut bytes =
            Vec::with_capacity(buffer_size(gpu, vertices.len(), MeshVertexLayout::STRIDE, false)?);
        let vertex_count = u32::try_from(vertices.len()).map_err(|_| CharacterError::BufferSize)?;
        for vertex in vertices {
            bytes.extend(vertex.to_bytes());
            bytes.extend([0; MeshVertexLayout::STRIDE - Vertex::LAYOUT.array_stride as usize]);
        }
        Ok(Self {
            first_vertex: 0,
            vertices: VertexStorage::Uploaded(upload(
                gpu,
                "character dynamic vertices",
                &bytes,
                wgpu::BufferUsages::VERTEX,
            )),
            vertex_count,
            indices: Some(upload_indices(gpu, indices, vertex_count)?),
        })
    }

    pub fn with_indices(&self, gpu: &GpuDevice, indices: &[u32]) -> Result<Self, CharacterError> {
        Ok(Self {
            vertices: self.vertices.clone(),
            first_vertex: self.first_vertex,
            vertex_count: self.vertex_count,
            indices: Some(upload_indices(gpu, indices, self.vertex_count)?),
        })
    }
}

pub(super) fn character_encoder(gpu: &GpuDevice, label: &'static str) -> wgpu::CommandEncoder {
    gpu.device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) })
}

impl IndexBuffer {
    /// The GPU memory the buffer was allocated with.
    pub(super) fn bytes(&self) -> u64 {
        self.buffer.size()
    }

    pub fn for_part(
        gpu: &GpuDevice,
        indices: &Indices,
        vertex_count: u32,
    ) -> Result<Option<Self>, CharacterError> {
        match indices {
            Indices::None => Ok(None),
            Indices::U16(indices) => upload_indices(gpu, indices, vertex_count).map(Some),
            Indices::U32(indices) => upload_indices(gpu, indices, vertex_count).map(Some),
        }
    }
}

trait Index: Copy + Into<u32> {
    const FORMAT: wgpu::IndexFormat;
    fn append(self, bytes: &mut Vec<u8>);
}

impl Index for u16 {
    const FORMAT: wgpu::IndexFormat = wgpu::IndexFormat::Uint16;

    fn append(self, bytes: &mut Vec<u8>) {
        bytes.extend(self.to_le_bytes());
    }
}

impl Index for u32 {
    const FORMAT: wgpu::IndexFormat = wgpu::IndexFormat::Uint32;

    fn append(self, bytes: &mut Vec<u8>) {
        bytes.extend(self.to_le_bytes());
    }
}

fn upload_indices<I: Index>(
    gpu: &GpuDevice,
    indices: &[I],
    vertex_count: u32,
) -> Result<IndexBuffer, CharacterError> {
    if !indices.len().is_multiple_of(3) || indices.iter().any(|&i| i.into() >= vertex_count) {
        return Err(CharacterError::Geometry("invalid triangle indices"));
    }
    let size = buffer_size(gpu, indices.len(), size_of::<I>(), false)?;
    let mut bytes = Vec::with_capacity(size);
    for &index in indices {
        index.append(&mut bytes);
    }
    Ok(IndexBuffer {
        buffer: upload(gpu, "character indices", &bytes, wgpu::BufferUsages::INDEX),
        format: I::FORMAT,
        count: u32::try_from(indices.len()).map_err(|_| CharacterError::BufferSize)?,
    })
}

pub(super) fn buffer_size(
    gpu: &GpuDevice,
    count: usize,
    stride: usize,
    storage: bool,
) -> Result<usize, CharacterError> {
    let limits = gpu.device().limits();
    let mut limit = limits.max_buffer_size;
    if storage {
        limit = limit.min(limits.max_storage_buffer_binding_size);
    }
    count
        .checked_mul(stride)
        .filter(|size| {
            (*size as u64)
                .checked_next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT)
                .is_some_and(|size| size <= limit)
        })
        .ok_or(CharacterError::BufferSize)
}

pub(super) fn upload(gpu: &GpuDevice, label: &str, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    gpu.device()
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytes,
            usage,
        })
}

pub(super) fn attribute<T: Copy>(values: Option<&[T]>, i: usize, default: T) -> T {
    values
        .and_then(|values| values.get(i))
        .copied()
        .unwrap_or(default)
}
