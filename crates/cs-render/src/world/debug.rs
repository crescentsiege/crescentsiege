//! CPU triangle traversal for depth-tested wireframe overlays.

use cs_formats::mesh::Indices;
use glam::{Mat4, Vec3};

pub(super) fn indexed_triangle(
    [a, b, c]: [usize; 3],
    mut position: impl FnMut(usize) -> Option<Vec3>,
    emit: &mut impl FnMut([Vec3; 3]),
) {
    if let (Some(a), Some(b), Some(c)) = (position(a), position(b), position(c)) {
        emit([a, b, c]);
    }
}

pub(super) fn mesh_triangles(
    positions: &[[f32; 3]],
    indices: &Indices,
    active: Option<&[u32]>,
    model: Mat4,
    emit: &mut impl FnMut([Vec3; 3]),
) {
    let mut triangle = |indices| {
        indexed_triangle(
            indices,
            |i| {
                positions
                    .get(i)
                    .map(|p| model.transform_point3(Vec3::from_array(*p)))
            },
            emit,
        );
    };
    let active = active.or(match indices {
        Indices::U32(list) => Some(list.as_slice()),
        _ => None,
    });
    if let Some(list) = active {
        for &indices in list.as_chunks::<3>().0 {
            triangle(indices.map(|i| i as usize));
        }
        return;
    }
    match indices {
        Indices::U16(list) => {
            for &indices in list.as_chunks::<3>().0 {
                triangle(indices.map(usize::from));
            }
        }
        Indices::None => {
            for i in (0..positions.len().saturating_sub(2)).step_by(3) {
                triangle([i, i + 1, i + 2]);
            }
        }
        Indices::U32(_) => {}
    }
}
