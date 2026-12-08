use crate::ColourPipeline;
use cs_formats::mesh::PrimitiveData;

/// Interleaved layout of the renderer's decoded vertex data (MESH-005).
#[derive(Debug)]
pub struct MeshVertexLayout;

impl MeshVertexLayout {
    pub const ATTRIBUTES: [wgpu::VertexAttribute; 8] = wgpu::vertex_attr_array![
        0 => Float32x3, // POSITION
        1 => Float32x3, // NORMAL
        2 => Float32,   // _CS_NORMAL_SCALE
        3 => Float32x2, // TEXCOORD_0
        4 => Float32x2, // TEXCOORD_1
        5 => Float32x4, // COLOR_0
        6 => Uint16x4,  // JOINTS_0
        7 => Float32x4, // WEIGHTS_0
    ];
    pub const STRIDE: usize = 84;
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: Self::STRIDE as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &Self::ATTRIBUTES,
    };
}

fn attribute<T: Copy>(values: Option<&[T]>, i: usize, default: T) -> T {
    values
        .and_then(|values| values.get(i))
        .copied()
        .unwrap_or(default)
}

pub(crate) fn pack_vertices(primitive: &PrimitiveData, colour_pipeline: ColourPipeline) -> Vec<u8> {
    let mut data = Vec::with_capacity(primitive.positions.len() * MeshVertexLayout::STRIDE);
    for (i, &position) in primitive.positions.iter().enumerate() {
        let normal = attribute(primitive.normals.as_deref(), i, [0.0, 0.0, 1.0]);
        let scale = attribute(primitive.normal_scales.as_deref(), i, 1.0);
        let uv0 = attribute(primitive.uv0.as_deref(), i, [0.0; 2]);
        let uv1 = attribute(primitive.uv1.as_deref(), i, [0.0; 2]);
        let color = colour_pipeline.decode_rgba(attribute(primitive.colors.as_deref(), i, [1.0; 4]));
        let joints = attribute(primitive.joints.as_deref(), i, [0; 4]);
        let weights = attribute(primitive.weights.as_deref(), i, [0.0; 4]);
        data.extend(
            position
                .into_iter()
                .chain(normal)
                .chain([scale])
                .chain(uv0)
                .chain(uv1)
                .chain(color)
                .flat_map(f32::to_le_bytes),
        );
        data.extend(joints.into_iter().flat_map(u16::to_le_bytes));
        data.extend(weights.into_iter().flat_map(f32::to_le_bytes));
    }
    data
}
