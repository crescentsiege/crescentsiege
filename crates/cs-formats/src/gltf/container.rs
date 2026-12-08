//! The glb container (glTF 2.0 binary): a 12-byte header (`glTF`, version 2, total length), a JSON chunk,
//! an optional BIN chunk, and possibly further chunks of unknown type, which are ignored. Every chunk
//! length is a multiple of 4; the JSON chunk is padded with spaces and the BIN chunk with zeros.

use super::error::GltfError;
use super::limits::{Limits, MAX_JSON_BYTES};

const MAGIC: u32 = 0x4654_6c67;
const VERSION: u32 = 2;
const CHUNK_JSON: u32 = 0x4e4f_534a;
const CHUNK_BIN: u32 = 0x004e_4942;
const HEADER: usize = 12;
const CHUNK_HEADER: usize = 8;

/// The chunks of a glb file.
pub(crate) struct Chunks<'a> {
    pub(crate) json: &'a [u8],
    pub(crate) bin: Option<&'a [u8]>,
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([
        b.first().copied()?,
        b.get(1).copied()?,
        b.get(2).copied()?,
        b.get(3).copied()?,
    ]))
}

fn bad(msg: impl Into<String>) -> GltfError {
    GltfError::Container(msg.into())
}

/// Splits a glb file into its chunks, checking the header, every length and the limits.
pub(crate) fn split<'a>(bytes: &'a [u8], limits: &Limits) -> Result<Chunks<'a>, GltfError> {
    if bytes.len() as u64 > limits.max_glb_bytes {
        return Err(GltfError::Limit {
            what: "glb file size",
            value: bytes.len() as u64,
            max: limits.max_glb_bytes,
        });
    }
    let magic = u32_at(bytes, 0).ok_or_else(|| bad("shorter than the 12-byte header"))?;
    if magic != MAGIC {
        return Err(bad("magic is not `glTF`"));
    }
    let version = u32_at(bytes, 4).ok_or_else(|| bad("shorter than the 12-byte header"))?;
    if version != VERSION {
        return Err(bad(format!("container version {version}; only 2 is supported")));
    }
    let length = u32_at(bytes, 8).ok_or_else(|| bad("shorter than the 12-byte header"))?;
    if u64::from(length) != bytes.len() as u64 {
        return Err(bad(format!(
            "header length {length} but the file has {} bytes",
            bytes.len()
        )));
    }
    let mut at = HEADER;
    let mut json = None;
    let mut bin = None;
    let mut index = 0usize;
    while at < bytes.len() {
        let len = u32_at(bytes, at).ok_or_else(|| bad(format!("chunk {index}: truncated chunk header")))?;
        let kind =
            u32_at(bytes, at + 4).ok_or_else(|| bad(format!("chunk {index}: truncated chunk header")))?;
        let len = len as usize;
        if !len.is_multiple_of(4) {
            return Err(bad(format!("chunk {index}: length {len} is not a multiple of 4")));
        }
        let start = at + CHUNK_HEADER;
        let end = start
            .checked_add(len)
            .filter(|e| *e <= bytes.len())
            .ok_or_else(|| {
                bad(format!(
                    "chunk {index}: length {len} runs past the end of the file"
                ))
            })?;
        let data = bytes.get(start..end).ok_or_else(|| bad("chunk out of range"))?;
        match (index, kind) {
            (0, CHUNK_JSON) => {
                if len > MAX_JSON_BYTES {
                    return Err(GltfError::Limit {
                        what: "JSON chunk size",
                        value: len as u64,
                        max: MAX_JSON_BYTES as u64,
                    });
                }
                json = Some(data);
            }
            (0, _) => return Err(bad("the first chunk is not JSON")),
            (1, CHUNK_BIN) => bin = Some(data),
            (_, CHUNK_JSON | CHUNK_BIN) => {
                return Err(bad(format!(
                    "chunk {index}: a second JSON or misplaced BIN chunk"
                )));
            }
            _ => {} // Unknown chunk types are ignored (glTF 2.0 §4.4.3).
        }
        at = end;
        index += 1;
    }
    let json = json.ok_or_else(|| bad("no JSON chunk"))?;
    Ok(Chunks { json, bin })
}

/// Builds a glb file from a JSON text and BIN data (omitted when empty), padding both chunks.
pub(crate) fn assemble(json: &[u8], bin: &[u8]) -> Result<Vec<u8>, GltfError> {
    let json_len = json.len().next_multiple_of(4);
    let bin_len = bin.len().next_multiple_of(4);
    let mut total = HEADER + CHUNK_HEADER + json_len;
    if !bin.is_empty() {
        total += CHUNK_HEADER + bin_len;
    }
    let total32 = u32::try_from(total).map_err(|_| GltfError::Write("file larger than 4 GiB".into()))?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&total32.to_le_bytes());
    out.extend_from_slice(&(json_len as u32).to_le_bytes());
    out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    out.extend_from_slice(json);
    out.resize(out.len() + json_len - json.len(), b' ');
    if !bin.is_empty() {
        out.extend_from_slice(&(bin_len as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(out.len() + bin_len - bin.len(), 0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_assemble() {
        let glb = assemble(br#"{"asset":{"version":"2.0"}}"#, &[1, 2, 3]).unwrap();
        assert_eq!(glb.len() % 4, 0);
        let c = split(&glb, &Limits::default()).unwrap();
        assert!(c.json.starts_with(b"{\"asset\""));
        assert_eq!(c.bin.unwrap(), &[1, 2, 3, 0]);
        let mut bad_len = glb.clone();
        bad_len[8] ^= 4;
        assert!(split(&bad_len, &Limits::default()).is_err());
        assert!(split(&glb[..11], &Limits::default()).is_err());
        let small = Limits {
            max_glb_bytes: 8,
            ..Limits::default()
        };
        assert!(matches!(split(&glb, &small), Err(GltfError::Limit { .. })));
    }

    #[test]
    fn unknown_chunks_are_ignored() {
        let mut glb = assemble(b"{}", &[9; 4]).unwrap();
        glb.extend_from_slice(&4u32.to_le_bytes());
        glb.extend_from_slice(b"XTRA");
        glb.extend_from_slice(&[0; 4]);
        let len = glb.len() as u32;
        glb[8..12].copy_from_slice(&len.to_le_bytes());
        let c = split(&glb, &Limits::default()).unwrap();
        assert_eq!(c.bin.unwrap(), &[9; 4]);
    }
}
