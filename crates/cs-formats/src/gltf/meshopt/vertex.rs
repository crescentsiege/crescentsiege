//! The attribute (vertex) codec, version 0 (header byte `0xa0`).
//!
//! Layout: the header byte, then blocks of up to [`vertex_block_size`] vertices, then a tail of
//! `max(stride, 32)` bytes whose last `stride` bytes are the "previous vertex" for the first block. Each
//! block stores, for each byte position `k` of the element in turn, the zigzag-encoded byte deltas from the
//! previous vertex's byte `k`, padded to a multiple of 16 values and split into groups of 16. A group header
//! of two bits per group (four groups per byte, least significant bits first) selects 0, 2, 4 or 8 bits per
//! value; packed values are stored most significant bits first, and a 2- or 4-bit value with all bits set
//! is followed (after the group's packed bytes) by an explicit byte.

use super::{Cursor, MeshoptError, alloc_zeroed};

const HEADER: u8 = 0xa0;
const BLOCK_BYTES: usize = 8192;
const BLOCK_MAX: usize = 256;
const GROUP: usize = 16;
const TAIL_MIN: usize = 32;

/// The number of vertices in each block for `stride`-byte vertices.
#[must_use]
pub fn vertex_block_size(stride: usize) -> usize {
    if stride == 0 {
        return BLOCK_MAX;
    }
    let n = (BLOCK_BYTES / stride) & !(GROUP - 1);
    n.min(BLOCK_MAX)
}

fn check_stride(stride: usize) -> Result<(), MeshoptError> {
    if stride == 0 || stride > 256 || !stride.is_multiple_of(4) {
        return Err(MeshoptError::InvalidParameters(
            "ATTRIBUTES byteStride must be a multiple of 4 from 4 to 256",
        ));
    }
    Ok(())
}

fn header_size(vertices: usize) -> usize {
    vertices.div_ceil(GROUP).div_ceil(4)
}

/// The smallest valid encoding of `count` vertices of `stride` bytes (all deltas zero).
#[must_use]
pub fn min_vertex_buffer_size(count: usize, stride: usize) -> u64 {
    let bs = vertex_block_size(stride) as u64;
    let count = count as u64;
    let stride64 = stride as u64;
    let full = count / bs.max(1);
    let rest = count % bs.max(1);
    let mut blocks = full.saturating_mul(header_size(bs as usize) as u64);
    if rest > 0 {
        blocks = blocks.saturating_add(header_size(rest as usize) as u64);
    }
    1u64.saturating_add(blocks.saturating_mul(stride64))
        .saturating_add(stride64.max(TAIL_MIN as u64))
}

fn unzigzag8(v: u8) -> u8 {
    (v >> 1) ^ 0u8.wrapping_sub(v & 1)
}

fn zigzag8(d: u8) -> u8 {
    (d << 1) ^ (((d as i8) >> 7) as u8)
}

/// Decodes `count` vertices of `stride` bytes.
///
/// # Errors
/// A bad stride or header, a stream shorter than the minimum for `count`, a truncated stream, or one that
/// does not end exactly at its tail.
pub fn decode_vertex_buffer(src: &[u8], count: usize, stride: usize) -> Result<Vec<u8>, MeshoptError> {
    check_stride(stride)?;
    let min = min_vertex_buffer_size(count, stride);
    if (src.len() as u64) < min {
        return Err(MeshoptError::TooShort {
            len: src.len(),
            count,
            min: usize::try_from(min).unwrap_or(usize::MAX),
        });
    }
    let header = src.first().copied().ok_or(MeshoptError::Truncated)?;
    if header != HEADER {
        return Err(MeshoptError::BadHeader {
            found: header,
            expected: HEADER,
        });
    }
    let tail_pad = stride.max(TAIL_MIN);
    let tail_start = src.len().checked_sub(stride).ok_or(MeshoptError::Truncated)?;
    let mut last = [0u8; 256];
    let tail = src.get(tail_start..).ok_or(MeshoptError::Truncated)?;
    for (dst, s) in last.iter_mut().zip(tail) {
        *dst = *s;
    }

    let mut out = alloc_zeroed(count, stride)?;
    let block = vertex_block_size(stride);
    let mut cur = Cursor::new(src, 1);
    let mut deltas = [0u8; BLOCK_MAX];
    let mut start = 0usize;
    while start < count {
        let n = block.min(count - start);
        let aligned = n.div_ceil(GROUP) * GROUP;
        for k in 0..stride {
            decode_bytes(
                &mut cur,
                deltas.get_mut(..aligned).ok_or(MeshoptError::Truncated)?,
            )?;
            let mut p = last.get(k).copied().unwrap_or(0);
            for (i, d) in deltas.iter().take(n).enumerate() {
                p = p.wrapping_add(unzigzag8(*d));
                if let Some(slot) = out.get_mut((start + i) * stride + k) {
                    *slot = p;
                }
            }
            if let Some(slot) = last.get_mut(k) {
                *slot = p;
            }
        }
        start += n;
    }
    if src.len().checked_sub(cur.pos) != Some(tail_pad) {
        return Err(MeshoptError::LengthMismatch);
    }
    Ok(out)
}

fn decode_bytes(cur: &mut Cursor<'_>, buf: &mut [u8]) -> Result<(), MeshoptError> {
    let header = cur.bytes(header_size(buf.len()))?;
    for (g, chunk) in buf.as_chunks_mut::<GROUP>().0.iter_mut().enumerate() {
        let hb = header.get(g / 4).copied().ok_or(MeshoptError::Truncated)?;
        match (hb >> ((g % 4) * 2)) & 3 {
            0 => chunk.fill(0),
            1 => decode_group(cur, chunk, 2)?,
            2 => decode_group(cur, chunk, 4)?,
            _ => chunk.copy_from_slice(cur.bytes(GROUP)?),
        }
    }
    Ok(())
}

fn decode_group(cur: &mut Cursor<'_>, out: &mut [u8], bits: usize) -> Result<(), MeshoptError> {
    let packed = cur.bytes(GROUP * bits / 8)?;
    let mask = ((1u16 << bits) - 1) as u8;
    let per_byte = 8 / bits;
    for (i, slot) in out.iter_mut().enumerate() {
        let byte = packed.get(i / per_byte).copied().ok_or(MeshoptError::Truncated)?;
        let shift = 8 - bits * (1 + i % per_byte);
        let enc = (byte >> shift) & mask;
        *slot = if enc == mask { cur.byte()? } else { enc };
    }
    Ok(())
}

/// Encodes `data` (whole vertices of `stride` bytes) with the version 0 attribute codec.
///
/// # Errors
/// A stride the codec does not allow, or `data` not a whole number of vertices.
pub fn encode_vertex_buffer(data: &[u8], stride: usize) -> Result<Vec<u8>, MeshoptError> {
    check_stride(stride)?;
    if !data.len().is_multiple_of(stride) {
        return Err(MeshoptError::InvalidParameters(
            "data is not a whole number of vertices",
        ));
    }
    let count = data.len() / stride;
    let first: Vec<u8> = data.get(..stride).map_or_else(|| vec![0; stride], <[u8]>::to_vec);
    let mut last = first.clone();
    let mut out = vec![HEADER];
    let block = vertex_block_size(stride);
    let mut deltas = [0u8; BLOCK_MAX];
    let mut start = 0usize;
    while start < count {
        let n = block.min(count - start);
        let aligned = n.div_ceil(GROUP) * GROUP;
        for k in 0..stride {
            deltas.fill(0);
            let mut p = last.get(k).copied().unwrap_or(0);
            for (i, d) in deltas.iter_mut().take(n).enumerate() {
                let v = data.get((start + i) * stride + k).copied().unwrap_or(0);
                *d = zigzag8(v.wrapping_sub(p));
                p = v;
            }
            if let Some(slot) = last.get_mut(k) {
                *slot = p;
            }
            encode_bytes(deltas.get(..aligned).unwrap_or(&[]), &mut out);
        }
        start += n;
    }
    out.resize(out.len() + stride.max(TAIL_MIN) - stride, 0);
    out.extend_from_slice(&first);
    Ok(out)
}

fn group_size(group: &[u8], bits: usize) -> Option<usize> {
    match bits {
        0 => group.iter().all(|v| *v == 0).then_some(0),
        8 => Some(GROUP),
        _ => {
            let mask = (1u16 << bits) - 1;
            let explicit = group.iter().filter(|v| u16::from(**v) >= mask).count();
            Some(GROUP * bits / 8 + explicit)
        }
    }
}

fn encode_bytes(buf: &[u8], out: &mut Vec<u8>) {
    let header_at = out.len();
    out.resize(header_at + header_size(buf.len()), 0);
    for (g, group) in buf.as_chunks::<GROUP>().0.iter().enumerate() {
        // The smallest encoding; on a tie the fewer bits.
        let mut best = (3u8, 8usize, GROUP);
        for (code, bits) in [(0u8, 0usize), (1, 2), (2, 4)] {
            if let Some(size) = group_size(group, bits)
                && size < best.2
            {
                best = (code, bits, size);
            }
        }
        if let Some(h) = out.get_mut(header_at + g / 4) {
            *h |= best.0 << ((g % 4) * 2);
        }
        encode_group(group, best.1, out);
    }
}

fn encode_group(group: &[u8], bits: usize, out: &mut Vec<u8>) {
    match bits {
        0 => {}
        8 => out.extend_from_slice(group),
        _ => {
            let mask = ((1u16 << bits) - 1) as u8;
            let per_byte = 8 / bits;
            let mut packed = [0u8; 8];
            for (i, v) in group.iter().enumerate() {
                let enc = if *v >= mask { mask } else { *v };
                let shift = 8 - bits * (1 + i % per_byte);
                if let Some(b) = packed.get_mut(i / per_byte) {
                    *b |= enc << shift;
                }
            }
            out.extend_from_slice(packed.get(..GROUP * bits / 8).unwrap_or(&[]));
            out.extend(group.iter().filter(|v| **v >= mask));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(data: &[u8], stride: usize) {
        let enc = encode_vertex_buffer(data, stride).unwrap();
        let dec = decode_vertex_buffer(&enc, data.len() / stride, stride).unwrap();
        assert_eq!(dec, data);
        assert!(enc.len() as u64 >= min_vertex_buffer_size(data.len() / stride, stride));
    }

    #[test]
    fn zigzag() {
        for d in 0..=255u8 {
            assert_eq!(unzigzag8(zigzag8(d)), d);
        }
        assert_eq!(zigzag8(1), 2);
        assert_eq!(zigzag8(0xff), 1);
    }

    #[test]
    fn round_trips() {
        round_trip(&[], 4);
        round_trip(&[1, 2, 3, 4], 4);
        let ramp: Vec<u8> = (0..4096u32).map(|i| (i * 7 % 251) as u8).collect();
        round_trip(&ramp, 4);
        round_trip(&ramp, 16);
        round_trip(&ramp[..4096 - 4096 % 12], 12);
        round_trip(&ramp[..256], 256);
        let smooth: Vec<u8> = (0..3000u32).flat_map(|i| (i / 3).to_le_bytes()).collect();
        round_trip(&smooth, 8);
        let zeros = vec![0u8; 40 * 20];
        round_trip(&zeros, 20);
    }

    #[test]
    fn refuses_bad_streams() {
        let data: Vec<u8> = (0..64u8).collect();
        let enc = encode_vertex_buffer(&data, 8).unwrap();
        assert!(decode_vertex_buffer(&enc, 8, 8).is_ok());
        let mut bad = enc.clone();
        bad[0] = 0xa1;
        assert!(matches!(
            decode_vertex_buffer(&bad, 8, 8),
            Err(MeshoptError::BadHeader { .. })
        ));
        let mut long = enc.clone();
        long.push(0);
        assert_eq!(
            decode_vertex_buffer(&long, 8, 8),
            Err(MeshoptError::LengthMismatch)
        );
        assert!(decode_vertex_buffer(&enc[..enc.len() - 1], 8, 8).is_err());
        assert!(decode_vertex_buffer(&enc, 8, 6).is_err());
        assert!(matches!(
            decode_vertex_buffer(&enc, 1 << 20, 8),
            Err(MeshoptError::TooShort { .. })
        ));
    }

    #[test]
    fn block_sizes() {
        assert_eq!(vertex_block_size(4), 256);
        assert_eq!(vertex_block_size(32), 256);
        assert_eq!(vertex_block_size(64), 128);
        assert_eq!(vertex_block_size(256), 32);
        assert_eq!(vertex_block_size(12), 256);
        assert_eq!(vertex_block_size(100), 80);
    }
}
