//! The triangle codec (version 1, header byte `0xe1`) and the index-sequence codec (version 1, header byte
//! `0xd1`).
//!
//! Triangle stream: the header, one code byte per triangle, a data area (code-auxiliary bytes and
//! base-128 deltas), and a 16-byte code-auxiliary table at the end. Decoding keeps a 16-entry edge FIFO
//! and a 16-entry vertex FIFO, a "next new vertex" counter and the last explicitly coded index:
//!
//! - code `< 0xf0`: the high nibble picks an edge (a, b) from the edge FIFO; the low nibble `fec` gives c:
//!   0 = the next new vertex, 1..=12 = a vertex FIFO entry, 13 / 14 = last − 1 / last + 1, 15 = an
//!   explicit delta from last.
//! - code `0xf0..=0xfd`: the low nibble picks a byte of the table, whose nibbles give b and c (a is new).
//! - code `0xfe` / `0xff`: a code-auxiliary byte follows in the data area; a is new (`0xfe`) or explicit
//!   (`0xff`); its nibbles give b and c as 0 = new, 1..=14 = FIFO entry, 15 = explicit. A code-auxiliary
//!   byte of 0 also resets the next-new-vertex counter to 0.
//!
//! The decoder must update both FIFOs exactly as below; the encoder mirrors it through the same
//! [`TriState`].
//!
//! Sequence stream: the header, one base-128 value per index (low bit: which of two baselines, then a
//! zigzag delta from that baseline), and a 4-byte zero tail.

use super::{Cursor, MeshoptError, alloc_zeroed, push_vbyte};

const TRI_HEADER: u8 = 0xe1;
const SEQ_HEADER: u8 = 0xd1;
const TABLE: usize = 16;
const SEQ_TAIL: usize = 4;

fn check_index_size(size: usize) -> Result<(), MeshoptError> {
    if size == 2 || size == 4 {
        Ok(())
    } else {
        Err(MeshoptError::InvalidParameters("index byteStride must be 2 or 4"))
    }
}

/// The smallest valid triangle stream for `count` indices.
#[must_use]
pub fn min_index_buffer_size(count: usize) -> u64 {
    1 + (count / 3) as u64 + TABLE as u64
}

/// The smallest valid sequence stream for `count` indices.
#[must_use]
pub fn min_index_sequence_size(count: usize) -> u64 {
    1 + count as u64 + SEQ_TAIL as u64
}

fn unzigzag32(v: u32) -> u32 {
    (v >> 1) ^ 0u32.wrapping_sub(v & 1)
}

fn zigzag32(d: u32) -> u32 {
    (d << 1) ^ (((d as i32) >> 31) as u32)
}

fn put_index(out: &mut [u8], at: usize, size: usize, v: u32) {
    let start = at * size;
    if size == 2 {
        if let Some(s) = out.get_mut(start..start + 2) {
            s.copy_from_slice(&(v as u16).to_le_bytes());
        }
    } else if let Some(s) = out.get_mut(start..start + 4) {
        s.copy_from_slice(&v.to_le_bytes());
    }
}

/// The decoder state of the triangle codec.
struct TriState {
    edges: [[u32; 2]; 16],
    edge_at: usize,
    verts: [u32; 16],
    vert_at: usize,
    next: u32,
    last: u32,
}

impl TriState {
    fn new() -> Self {
        TriState {
            edges: [[u32::MAX; 2]; 16],
            edge_at: 0,
            verts: [u32::MAX; 16],
            vert_at: 0,
            next: 0,
            last: 0,
        }
    }

    fn edge(&self, back: usize) -> [u32; 2] {
        self.edges
            .get(self.edge_at.wrapping_sub(back) & 15)
            .copied()
            .unwrap_or([u32::MAX; 2])
    }

    fn vert(&self, back: usize) -> u32 {
        self.verts
            .get(self.vert_at.wrapping_sub(back) & 15)
            .copied()
            .unwrap_or(u32::MAX)
    }

    fn push_edge(&mut self, a: u32, b: u32) {
        if let Some(e) = self.edges.get_mut(self.edge_at & 15) {
            *e = [a, b];
        }
        self.edge_at = (self.edge_at + 1) & 15;
    }

    fn push_vert(&mut self, v: u32, advance: bool) {
        if let Some(e) = self.verts.get_mut(self.vert_at & 15) {
            *e = v;
        }
        self.vert_at = (self.vert_at + usize::from(advance)) & 15;
    }

    fn explicit(&mut self, cur: &mut Cursor<'_>) -> Result<u32, MeshoptError> {
        let v = cur.vbyte()?;
        self.last = self.last.wrapping_add(unzigzag32(v));
        Ok(self.last)
    }

    /// Code `< 0xf0`: an edge from the FIFO plus a third vertex.
    fn edge_triangle(&mut self, code: u8, cur: &mut Cursor<'_>) -> Result<[u32; 3], MeshoptError> {
        let [a, b] = self.edge(1 + usize::from(code >> 4));
        let fec = code & 15;
        let c = if fec < 13 {
            let c = if fec == 0 {
                self.next
            } else {
                self.vert(1 + usize::from(fec))
            };
            self.next = self.next.wrapping_add(u32::from(fec == 0));
            self.push_vert(c, fec == 0);
            c
        } else {
            let c = match fec {
                13 => self.last.wrapping_sub(1),
                14 => self.last.wrapping_add(1),
                _ => {
                    let v = cur.vbyte()?;
                    self.last.wrapping_add(unzigzag32(v))
                }
            };
            self.last = c;
            self.push_vert(c, true);
            c
        };
        self.push_edge(c, b);
        self.push_edge(a, c);
        Ok([a, b, c])
    }

    /// Code `0xf0..=0xfd`: a new vertex and two from the table byte.
    fn table_triangle(&mut self, aux: u8) -> [u32; 3] {
        let feb = usize::from(aux >> 4);
        let fec = usize::from(aux & 15);
        let a = self.next;
        self.next = self.next.wrapping_add(1);
        let b = if feb == 0 { self.next } else { self.vert(feb) };
        self.next = self.next.wrapping_add(u32::from(feb == 0));
        let c = if fec == 0 { self.next } else { self.vert(fec) };
        self.next = self.next.wrapping_add(u32::from(fec == 0));
        self.push_vert(a, true);
        self.push_vert(b, feb == 0);
        self.push_vert(c, fec == 0);
        self.push_edge(b, a);
        self.push_edge(c, b);
        self.push_edge(a, c);
        [a, b, c]
    }

    /// Code `0xfe` / `0xff`: a code-auxiliary byte from the data area.
    fn free_triangle(&mut self, code: u8, cur: &mut Cursor<'_>) -> Result<[u32; 3], MeshoptError> {
        let aux = cur.byte()?;
        let a_new = code == 0xfe;
        let feb = usize::from(aux >> 4);
        let fec = usize::from(aux & 15);
        if aux == 0 {
            self.next = 0;
        }
        let take_next = |s: &mut TriState| {
            let v = s.next;
            s.next = s.next.wrapping_add(1);
            v
        };
        let mut a = if a_new { take_next(self) } else { 0 };
        let mut b = if feb == 0 { take_next(self) } else { self.vert(feb) };
        let mut c = if fec == 0 { take_next(self) } else { self.vert(fec) };
        if !a_new {
            a = self.explicit(cur)?;
        }
        if feb == 15 {
            b = self.explicit(cur)?;
        }
        if fec == 15 {
            c = self.explicit(cur)?;
        }
        self.push_vert(a, true);
        self.push_vert(b, feb == 0 || feb == 15);
        self.push_vert(c, fec == 0 || fec == 15);
        self.push_edge(b, a);
        self.push_edge(c, b);
        self.push_edge(a, c);
        Ok([a, b, c])
    }
}

/// Decodes a triangle stream of `count` indices (a multiple of 3) into `index_size`-byte (2 or 4)
/// little-endian indices; 16-bit output keeps the low 16 bits.
///
/// # Errors
/// Bad parameters or header, a stream shorter than the minimum, or one whose data area does not end
/// exactly at the code-auxiliary table.
pub fn decode_index_buffer(src: &[u8], count: usize, index_size: usize) -> Result<Vec<u8>, MeshoptError> {
    check_index_size(index_size)?;
    if !count.is_multiple_of(3) {
        return Err(MeshoptError::InvalidParameters(
            "TRIANGLES count must be a multiple of 3",
        ));
    }
    let min = min_index_buffer_size(count);
    if (src.len() as u64) < min {
        return Err(MeshoptError::TooShort {
            len: src.len(),
            count,
            min: usize::try_from(min).unwrap_or(usize::MAX),
        });
    }
    let header = src.first().copied().ok_or(MeshoptError::Truncated)?;
    if header != TRI_HEADER {
        return Err(MeshoptError::BadHeader {
            found: header,
            expected: TRI_HEADER,
        });
    }
    let tris = count / 3;
    let table_at = src.len() - TABLE;
    let codes = src.get(1..1 + tris).ok_or(MeshoptError::Truncated)?;
    let table = src.get(table_at..).ok_or(MeshoptError::Truncated)?;
    let mut cur = Cursor::new(src, 1 + tris);
    let mut out = alloc_zeroed(count, index_size)?;
    let mut st = TriState::new();
    for (t, &code) in codes.iter().enumerate() {
        let tri = if code < 0xf0 {
            st.edge_triangle(code, &mut cur)?
        } else if code < 0xfe {
            let aux = table.get(usize::from(code & 15)).copied().unwrap_or(0);
            st.table_triangle(aux)
        } else {
            st.free_triangle(code, &mut cur)?
        };
        for (j, v) in tri.into_iter().enumerate() {
            put_index(&mut out, t * 3 + j, index_size, v);
        }
    }
    if cur.pos != table_at {
        return Err(MeshoptError::LengthMismatch);
    }
    Ok(out)
}

/// Decodes an index-sequence stream of `count` indices into `index_size`-byte (2 or 4) indices.
///
/// # Errors
/// Bad parameters or header, a stream shorter than the minimum, or one that does not end exactly at its
/// 4-byte tail.
pub fn decode_index_sequence(src: &[u8], count: usize, index_size: usize) -> Result<Vec<u8>, MeshoptError> {
    check_index_size(index_size)?;
    let min = min_index_sequence_size(count);
    if (src.len() as u64) < min {
        return Err(MeshoptError::TooShort {
            len: src.len(),
            count,
            min: usize::try_from(min).unwrap_or(usize::MAX),
        });
    }
    let header = src.first().copied().ok_or(MeshoptError::Truncated)?;
    if header != SEQ_HEADER {
        return Err(MeshoptError::BadHeader {
            found: header,
            expected: SEQ_HEADER,
        });
    }
    let end = src.len() - SEQ_TAIL;
    let mut cur = Cursor::new(src, 1);
    let mut out = alloc_zeroed(count, index_size)?;
    let mut last = (0u32, 0u32);
    for i in 0..count {
        if cur.pos >= end {
            return Err(MeshoptError::Truncated);
        }
        let v = cur.vbyte()?;
        let base = if v & 1 == 0 { &mut last.0 } else { &mut last.1 };
        let index = base.wrapping_add(unzigzag32(v >> 1));
        *base = index;
        put_index(&mut out, i, index_size, index);
    }
    if cur.pos != end {
        return Err(MeshoptError::LengthMismatch);
    }
    Ok(out)
}

/// Encodes triangles with the version 1 triangle codec. Triangles are kept exactly as given (never
/// rotated), so decoding returns `indices` unchanged.
///
/// # Errors
/// `indices.len()` not a multiple of 3.
pub fn encode_index_buffer(indices: &[u32]) -> Result<Vec<u8>, MeshoptError> {
    if !indices.len().is_multiple_of(3) {
        return Err(MeshoptError::InvalidParameters(
            "TRIANGLES count must be a multiple of 3",
        ));
    }
    let mut codes = Vec::with_capacity(indices.len() / 3);
    let mut data = Vec::new();
    let mut st = TriState::new();
    for &[a, b, c] in indices.as_chunks::<3>().0 {
        let code = encode_triangle(&mut st, a, b, c, &mut data);
        codes.push(code);
    }
    let mut out = Vec::with_capacity(1 + codes.len() + data.len() + TABLE);
    out.push(TRI_HEADER);
    out.extend_from_slice(&codes);
    out.extend_from_slice(&data);
    out.extend_from_slice(&[0u8; TABLE]);
    Ok(out)
}

/// Picks a code for one triangle and updates the state exactly as the decoder will.
fn encode_triangle(st: &mut TriState, a: u32, b: u32, c: u32, data: &mut Vec<u8>) -> u8 {
    // An edge (a, b) still in the FIFO: codes 0x00..=0xef.
    if let Some(fe) = (0..15usize).find(|fe| st.edge(1 + fe) == [a, b]) {
        let fec: u8 = if c == st.next {
            0
        } else if let Some(f) = (1..13usize).find(|f| st.vert(1 + f) == c) {
            f as u8
        } else if c == st.last.wrapping_sub(1) {
            13
        } else if c == st.last.wrapping_add(1) {
            14
        } else {
            15
        };
        let code = ((fe as u8) << 4) | fec;
        if fec == 15 {
            push_vbyte(data, zigzag32(c.wrapping_sub(st.last)));
        }
        st.edge_triangle_known(code, c);
        return code;
    }
    // Otherwise the free path: 0xfe if a is the next new vertex, else 0xff.
    let a_new = a == st.next;
    let mut n = st.next.wrapping_add(u32::from(a_new));
    let feb = if b == n {
        n = n.wrapping_add(1);
        0
    } else {
        (1..15usize).find(|f| st.vert(*f) == b).unwrap_or(15)
    };
    let mut fec = if c == n {
        0
    } else {
        (1..15usize).find(|f| st.vert(*f) == c).unwrap_or(15)
    };
    // A code-auxiliary byte of 0 resets the counter; only use it when that changes nothing.
    if feb == 0 && fec == 0 && st.next != 0 {
        fec = 15;
    }
    let aux = ((feb as u8) << 4) | fec as u8;
    let code = if a_new { 0xfe } else { 0xff };
    data.push(aux);
    let mut last = st.last;
    for (v, explicit) in [(a, !a_new), (b, feb == 15), (c, fec == 15)] {
        if explicit {
            push_vbyte(data, zigzag32(v.wrapping_sub(last)));
            last = v;
        }
    }
    st.free_triangle_known(code, aux, [a, b, c]);
    code
}

impl TriState {
    /// The state update of [`TriState::edge_triangle`] when the third vertex is already known.
    fn edge_triangle_known(&mut self, code: u8, c: u32) {
        let [a, b] = self.edge(1 + usize::from(code >> 4));
        let fec = code & 15;
        if fec < 13 {
            self.next = self.next.wrapping_add(u32::from(fec == 0));
            self.push_vert(c, fec == 0);
        } else {
            self.last = c;
            self.push_vert(c, true);
        }
        self.push_edge(c, b);
        self.push_edge(a, c);
    }

    /// The state update of [`TriState::free_triangle`] when the vertices are already known.
    fn free_triangle_known(&mut self, code: u8, aux: u8, [a, b, c]: [u32; 3]) {
        let a_new = code == 0xfe;
        let feb = usize::from(aux >> 4);
        let fec = usize::from(aux & 15);
        if aux == 0 {
            self.next = 0;
        }
        self.next = self
            .next
            .wrapping_add(u32::from(a_new) + u32::from(feb == 0) + u32::from(fec == 0));
        if !a_new {
            self.last = a;
        }
        if feb == 15 {
            self.last = b;
        }
        if fec == 15 {
            self.last = c;
        }
        self.push_vert(a, true);
        self.push_vert(b, feb == 0 || feb == 15);
        self.push_vert(c, fec == 0 || fec == 15);
        self.push_edge(b, a);
        self.push_edge(c, b);
        self.push_edge(a, c);
    }
}

/// Encodes indices with the version 1 index-sequence codec.
///
/// # Errors
/// An index more than 2^30 away from both baselines (the codec cannot represent it).
pub fn encode_index_sequence(indices: &[u32]) -> Result<Vec<u8>, MeshoptError> {
    let mut out = Vec::with_capacity(1 + indices.len() + SEQ_TAIL);
    out.push(SEQ_HEADER);
    // (baseline 0, baseline 1), and which one the previous index used.
    let mut last = (0u32, 0u32);
    let mut current = false;
    for &index in indices {
        let fits = |base: u32| {
            let d = index.wrapping_sub(base) as i32;
            (-(1i32 << 30)..(1i32 << 30)).contains(&d)
        };
        let small = |base: u32| (index.wrapping_sub(base) as i32).unsigned_abs();
        let pick = |which: bool| if which { last.1 } else { last.0 };
        let (cur, other) = (pick(current), pick(!current));
        if !fits(cur) || (fits(other) && small(other) < small(cur)) {
            current = !current;
        }
        let base = pick(current);
        if !fits(base) {
            return Err(MeshoptError::Unencodable(index));
        }
        let v = zigzag32(index.wrapping_sub(base));
        push_vbyte(&mut out, (v << 1) | u32::from(current));
        if current {
            last.1 = index;
        } else {
            last.0 = index;
        }
    }
    out.extend_from_slice(&[0u8; SEQ_TAIL]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_u32(bytes: &[u8]) -> Vec<u32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect()
    }

    fn grid(w: u32, h: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let i = y * (w + 1) + x;
                out.extend_from_slice(&[i, i + w + 1, i + 1, i + 1, i + w + 1, i + w + 2]);
            }
        }
        out
    }

    #[test]
    fn triangles_round_trip_exactly() {
        let cases: Vec<Vec<u32>> = vec![
            vec![],
            vec![0, 1, 2],
            vec![5, 3, 1, 1, 3, 9],
            vec![0, 0, 0, 7, 7, 7, 0, 1, 2, 2, 1, 0],
            grid(10, 7),
            (0..300u32).rev().collect(),
            vec![100_000, 3, u32::MAX, 0, 1, 2, 2, 1, 0, 1, 2, 3, 0, 1, 2],
        ];
        for idx in cases {
            let enc = encode_index_buffer(&idx).unwrap();
            let dec = decode_index_buffer(&enc, idx.len(), 4).unwrap();
            assert_eq!(decode_u32(&dec), idx);
        }
    }

    #[test]
    fn triangles_after_counter_reset_case() {
        // b and c new with a explicit, while next != 0: must not produce a reset byte.
        let idx = vec![0, 1, 2, 9, 3, 4];
        let enc = encode_index_buffer(&idx).unwrap();
        assert_eq!(decode_u32(&decode_index_buffer(&enc, 6, 4).unwrap()), idx);
        let idx = vec![0, 1, 2, 3, 4, 5, 0, 1, 2];
        let enc = encode_index_buffer(&idx).unwrap();
        assert_eq!(decode_u32(&decode_index_buffer(&enc, 9, 4).unwrap()), idx);
    }

    #[test]
    fn sequences_round_trip() {
        let cases: Vec<Vec<u32>> = vec![
            vec![],
            vec![0],
            vec![5, 4, 3, 1000, 1001, 2, 70_000, 0, (1 << 30) + 5],
            grid(4, 4),
        ];
        for idx in cases {
            let enc = encode_index_sequence(&idx).unwrap();
            let dec = decode_index_sequence(&enc, idx.len(), 4).unwrap();
            assert_eq!(decode_u32(&dec), idx);
        }
        assert!(encode_index_sequence(&[0, 0x8000_0000]).is_err());
    }

    #[test]
    fn sixteen_bit_output() {
        let idx = vec![1u32, 2, 3, 65_535, 0, 1];
        let enc = encode_index_buffer(&idx).unwrap();
        let dec = decode_index_buffer(&enc, 6, 2).unwrap();
        let got: Vec<u16> = dec
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        assert_eq!(got, vec![1, 2, 3, 65_535, 0, 1]);
    }

    #[test]
    fn refuses_bad_streams() {
        let idx = grid(3, 3);
        let enc = encode_index_buffer(&idx).unwrap();
        let mut bad = enc.clone();
        bad[0] = 0xe0;
        assert!(decode_index_buffer(&bad, idx.len(), 4).is_err());
        let mut long = enc.clone();
        long.push(0);
        assert!(decode_index_buffer(&long, idx.len(), 4).is_err());
        assert!(decode_index_buffer(&enc, idx.len(), 3).is_err());
        assert!(decode_index_buffer(&enc, 1, 4).is_err());
        let seq = encode_index_sequence(&idx).unwrap();
        assert!(decode_index_sequence(&seq[..seq.len() - 1], idx.len(), 4).is_err());
        assert!(decode_index_sequence(&seq, idx.len() + 1, 4).is_err());
        let mut bad = seq.clone();
        bad[0] = 0xd0;
        assert!(decode_index_sequence(&bad, idx.len(), 4).is_err());
    }
}
