//! TST-003: the pure-Rust `EXT_meshopt_compression` decoder must never panic or allocate beyond its
//! bound (ARCH-121). Whatever decodes re-encodes and decodes to the same bytes.
#![no_main]

use cs_formats::gltf::meshopt::{
    self, MeshoptFilter, MeshoptMode, encode_index_buffer, encode_index_sequence, encode_vertex_buffer,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((head, src)) = data.split_first_chunk::<4>() else {
        return;
    };
    let mode = match head[0] % 3 {
        0 => MeshoptMode::Attributes,
        1 => MeshoptMode::Triangles,
        _ => MeshoptMode::Indices,
    };
    let filter = match (head[0] / 3) % 4 {
        0 => MeshoptFilter::None,
        1 => MeshoptFilter::Octahedral,
        2 => MeshoptFilter::Quaternion,
        _ => MeshoptFilter::Exponential,
    };
    let stride = match mode {
        MeshoptMode::Attributes => usize::from(head[1] % 65) * 4,
        _ => {
            if head[1] & 1 == 0 {
                2
            } else {
                4
            }
        }
    };
    let count = usize::from(u16::from_le_bytes([head[2], head[3]]));
    let Ok(out) = meshopt::decode(mode, filter, count, stride, src, 1 << 24) else {
        return;
    };
    assert_eq!(out.len(), count * stride);
    if filter != MeshoptFilter::None {
        return;
    }
    let indices = || -> Vec<u32> {
        if stride == 2 {
            out.as_chunks::<2>()
                .0
                .iter()
                .map(|c| u32::from(u16::from_le_bytes(*c)))
                .collect()
        } else {
            out.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect()
        }
    };
    let again = match mode {
        MeshoptMode::Attributes => encode_vertex_buffer(&out, stride).expect("encode"),
        MeshoptMode::Triangles => encode_index_buffer(&indices()).expect("encode"),
        MeshoptMode::Indices => match encode_index_sequence(&indices()) {
            Ok(e) => e,
            Err(_) => return,
        },
    };
    let back =
        meshopt::decode(mode, filter, count, stride, &again, 1 << 24).expect("re-encoded stream decodes");
    assert_eq!(back, out);
});
