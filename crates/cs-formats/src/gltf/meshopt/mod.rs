//! A pure-Rust codec for the `EXT_meshopt_compression` bitstream (glTF extension, version 0 attribute
//! codec, version 1 triangle and index-sequence codecs, and the four filters).
//!
//! The decoders take untrusted bytes: they check every read, refuse a stream whose length does not match
//! exactly, and check before allocating that the input is long enough to produce the requested output
//! (each codec has a minimum encoded size per element, so the output is bounded by a small multiple of the
//! input). They never panic.
//!
//! The encoders are used by the glb writer ([`crate::gltf::GlbBuilder`]). They produce valid streams that
//! any conforming decoder reads back exactly; they do not try to match another encoder's byte output. In
//! particular the triangle encoder never rotates triangles, so a decoded index buffer is identical to the
//! encoded one (progressive meshes rely on index positions, MESH-010).

mod filter;
mod index;
mod vertex;

pub use filter::{decode_filter_exponential, decode_filter_octahedral, decode_filter_quaternion};
pub use index::{
    decode_index_buffer, decode_index_sequence, encode_index_buffer, encode_index_sequence,
    min_index_buffer_size, min_index_sequence_size,
};
pub use vertex::{decode_vertex_buffer, encode_vertex_buffer, min_vertex_buffer_size, vertex_block_size};

/// The `mode` of an `EXT_meshopt_compression` buffer view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MeshoptMode {
    /// `ATTRIBUTES`: the vertex codec; `byteStride` is a multiple of 4, at most 256.
    Attributes,
    /// `TRIANGLES`: the triangle index codec; `count` is a multiple of 3, `byteStride` is 2 or 4.
    Triangles,
    /// `INDICES`: the index-sequence codec; `byteStride` is 2 or 4.
    Indices,
}

impl MeshoptMode {
    /// The JSON name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            MeshoptMode::Attributes => "ATTRIBUTES",
            MeshoptMode::Triangles => "TRIANGLES",
            MeshoptMode::Indices => "INDICES",
        }
    }

    /// Parses the JSON name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<MeshoptMode> {
        match name {
            "ATTRIBUTES" => Some(MeshoptMode::Attributes),
            "TRIANGLES" => Some(MeshoptMode::Triangles),
            "INDICES" => Some(MeshoptMode::Indices),
            _ => None,
        }
    }
}

/// The `filter` of an `EXT_meshopt_compression` buffer view (attributes mode only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MeshoptFilter {
    /// `NONE`.
    #[default]
    None,
    /// `OCTAHEDRAL`: `byteStride` 4 (`i8` components) or 8 (`i16`).
    Octahedral,
    /// `QUATERNION`: `byteStride` 8.
    Quaternion,
    /// `EXPONENTIAL`: `byteStride` a multiple of 4.
    Exponential,
}

impl MeshoptFilter {
    /// The JSON name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            MeshoptFilter::None => "NONE",
            MeshoptFilter::Octahedral => "OCTAHEDRAL",
            MeshoptFilter::Quaternion => "QUATERNION",
            MeshoptFilter::Exponential => "EXPONENTIAL",
        }
    }

    /// Parses the JSON name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<MeshoptFilter> {
        match name {
            "NONE" => Some(MeshoptFilter::None),
            "OCTAHEDRAL" => Some(MeshoptFilter::Octahedral),
            "QUATERNION" => Some(MeshoptFilter::Quaternion),
            "EXPONENTIAL" => Some(MeshoptFilter::Exponential),
            _ => None,
        }
    }
}

/// Why a meshopt stream could not be decoded or encoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MeshoptError {
    /// The header byte is not the one the extension requires for this mode.
    #[error("bad header byte 0x{found:02x} (expected 0x{expected:02x})")]
    BadHeader {
        /// The byte found.
        found: u8,
        /// The byte required.
        expected: u8,
    },
    /// The stream is shorter than the smallest valid encoding of `count` elements.
    #[error("stream of {len} bytes is too short for {count} elements (at least {min} bytes)")]
    TooShort {
        /// Stream length.
        len: usize,
        /// Elements requested.
        count: usize,
        /// Minimum length.
        min: usize,
    },
    /// The stream ended in the middle of an element.
    #[error("stream truncated")]
    Truncated,
    /// The stream decoded but did not end exactly where it must (trailing or missing bytes).
    #[error("stream length does not match its contents")]
    LengthMismatch,
    /// A parameter combination the extension does not allow.
    #[error("invalid parameters: {0}")]
    InvalidParameters(&'static str),
    /// The output would be larger than the caller's limit or than memory can address.
    #[error("decoded size {0} bytes is too large")]
    TooLarge(u64),
    /// An index sequence delta that the codec cannot represent (more than 2^30 from both baselines).
    #[error("index {0} cannot be encoded")]
    Unencodable(u32),
}

/// Decodes one `EXT_meshopt_compression` buffer view: `count` elements of `stride` bytes from `src`, then
/// applies `filter`. The result is exactly `count * stride` bytes.
///
/// # Errors
/// A parameter the extension does not allow for `mode`, a malformed or truncated stream, or an output above
/// `max_bytes`.
pub fn decode(
    mode: MeshoptMode,
    filter: MeshoptFilter,
    count: usize,
    stride: usize,
    src: &[u8],
    max_bytes: u64,
) -> Result<Vec<u8>, MeshoptError> {
    let size = (count as u64).saturating_mul(stride as u64);
    if size > max_bytes {
        return Err(MeshoptError::TooLarge(size));
    }
    match mode {
        MeshoptMode::Attributes => {
            check_filter(filter, stride)?;
            let mut out = decode_vertex_buffer(src, count, stride)?;
            match filter {
                MeshoptFilter::None => {}
                MeshoptFilter::Octahedral => decode_filter_octahedral(&mut out, stride),
                MeshoptFilter::Quaternion => decode_filter_quaternion(&mut out),
                MeshoptFilter::Exponential => decode_filter_exponential(&mut out),
            }
            Ok(out)
        }
        MeshoptMode::Triangles => {
            if filter != MeshoptFilter::None {
                return Err(MeshoptError::InvalidParameters(
                    "filters apply to ATTRIBUTES only",
                ));
            }
            decode_index_buffer(src, count, stride)
        }
        MeshoptMode::Indices => {
            if filter != MeshoptFilter::None {
                return Err(MeshoptError::InvalidParameters(
                    "filters apply to ATTRIBUTES only",
                ));
            }
            decode_index_sequence(src, count, stride)
        }
    }
}

/// Checks that `filter` is allowed with attribute `stride`.
///
/// # Errors
/// The combination the extension forbids.
pub fn check_filter(filter: MeshoptFilter, stride: usize) -> Result<(), MeshoptError> {
    let ok = match filter {
        MeshoptFilter::None | MeshoptFilter::Exponential => true,
        MeshoptFilter::Octahedral => stride == 4 || stride == 8,
        MeshoptFilter::Quaternion => stride == 8,
    };
    if ok {
        Ok(())
    } else {
        Err(MeshoptError::InvalidParameters(
            "OCTAHEDRAL needs byteStride 4 or 8 and QUATERNION byteStride 8",
        ))
    }
}

/// A forward-only reader over a stream, every read bounds-checked.
struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Cursor { data, pos }
    }

    fn byte(&mut self) -> Result<u8, MeshoptError> {
        let b = *self.data.get(self.pos).ok_or(MeshoptError::Truncated)?;
        self.pos += 1;
        Ok(b)
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], MeshoptError> {
        let end = self.pos.checked_add(n).ok_or(MeshoptError::Truncated)?;
        let s = self.data.get(self.pos..end).ok_or(MeshoptError::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    /// A little-endian base-128 value of up to five bytes, as the index codecs store it. Bits above 32 are
    /// dropped.
    fn vbyte(&mut self) -> Result<u32, MeshoptError> {
        let lead = self.byte()?;
        if lead < 128 {
            return Ok(u32::from(lead));
        }
        let mut result = u32::from(lead & 127);
        let mut shift = 7u32;
        for _ in 0..4 {
            let group = self.byte()?;
            result |= u32::from(group & 127).wrapping_shl(shift);
            shift += 7;
            if group < 128 {
                break;
            }
        }
        Ok(result)
    }
}

fn push_vbyte(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let more = v > 127;
        out.push(((v & 127) as u8) | if more { 128 } else { 0 });
        v >>= 7;
        if !more {
            break;
        }
    }
}

fn alloc_zeroed(count: usize, size: usize) -> Result<Vec<u8>, MeshoptError> {
    let n = count.checked_mul(size).ok_or(MeshoptError::TooLarge(u64::MAX))?;
    Ok(vec![0u8; n])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vbyte_round_trip() {
        for v in [0u32, 1, 127, 128, 300, 16_383, 16_384, 1 << 28, u32::MAX] {
            let mut out = Vec::new();
            push_vbyte(&mut out, v);
            let mut c = Cursor::new(&out, 0);
            assert_eq!(c.vbyte().unwrap(), v);
            assert_eq!(c.pos, out.len());
        }
    }

    #[test]
    fn names_round_trip() {
        for m in [
            MeshoptMode::Attributes,
            MeshoptMode::Triangles,
            MeshoptMode::Indices,
        ] {
            assert_eq!(MeshoptMode::from_name(m.as_str()), Some(m));
        }
        for f in [
            MeshoptFilter::None,
            MeshoptFilter::Octahedral,
            MeshoptFilter::Quaternion,
            MeshoptFilter::Exponential,
        ] {
            assert_eq!(MeshoptFilter::from_name(f.as_str()), Some(f));
        }
        assert_eq!(MeshoptMode::from_name("attributes"), None);
    }
}
