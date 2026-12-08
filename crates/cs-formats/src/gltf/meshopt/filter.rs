//! The decode filters of `EXT_meshopt_compression`, applied in place after the attribute codec. The
//! arithmetic is IEEE single precision in the order the extension specifies, with C-style truncating
//! float-to-integer conversion and wrapping narrowing.

/// `OCTAHEDRAL`: each element is four `i8` (stride 4) or `i16` (stride 8) components; x and y are the
/// octahedral coordinates, z stores 1.0 at the same scale, w is kept. Output: a unit vector in x, y, z.
pub fn decode_filter_octahedral(data: &mut [u8], stride: usize) {
    if stride == 4 {
        for e in data.as_chunks_mut::<4>().0 {
            let [x, y, z, w] = *e;
            let [x, y, z] = octahedral(f32::from(x as i8), f32::from(y as i8), f32::from(z as i8), 127.0);
            *e = [x as i8 as u8, y as i8 as u8, z as i8 as u8, w];
        }
    } else if stride == 8 {
        for e in data.as_chunks_mut::<8>().0 {
            let [x0, x1, y0, y1, z0, z1, w0, w1] = *e;
            let get = |lo: u8, hi: u8| f32::from(i16::from_le_bytes([lo, hi]));
            let [x, y, z] = octahedral(get(x0, x1), get(y0, y1), get(z0, z1), 32767.0);
            let [x0, x1] = (x as i16).to_le_bytes();
            let [y0, y1] = (y as i16).to_le_bytes();
            let [z0, z1] = (z as i16).to_le_bytes();
            *e = [x0, x1, y0, y1, z0, z1, w0, w1];
        }
    }
}

/// `int(v * scale ± 0.5)` with the sign taken from `v` (not from the product), as the extension's
/// reference code rounds.
fn round_scaled(v: f32, scale: f32) -> i32 {
    (v * scale + if v >= 0.0 { 0.5 } else { -0.5 }) as i32
}

fn octahedral(x: f32, y: f32, zs: f32, max: f32) -> [i32; 3] {
    let z = zs - x.abs() - y.abs();
    let t = if z >= 0.0 { 0.0 } else { z };
    let x = x + if x >= 0.0 { t } else { -t };
    let y = y + if y >= 0.0 { t } else { -t };
    let l = (x * x + y * y + z * z).sqrt();
    let s = max / l;
    [round_scaled(x, s), round_scaled(y, s), round_scaled(z, s)]
}

/// `QUATERNION`: each element is four `i16`; three components plus, in the last, a scale in the high bits
/// and in its two low bits the index of the component that was dropped (reconstructed as the largest).
pub fn decode_filter_quaternion(data: &mut [u8]) {
    let scale = 32767.0f32 / 2.0f32.sqrt();
    for e in data.as_chunks_mut::<8>().0 {
        let [a0, a1, b0, b1, c0, c1, d0, d1] = *e;
        let (qx, qy, qz, qw) = (
            i16::from_le_bytes([a0, a1]),
            i16::from_le_bytes([b0, b1]),
            i16::from_le_bytes([c0, c1]),
            i16::from_le_bytes([d0, d1]),
        );
        let sf = i32::from(qw) | 3;
        let s = sf as f32;
        let (x, y, z) = (f32::from(qx), f32::from(qy), f32::from(qz));
        let ws = s * s;
        let ww = ws * 2.0 - x * x - y * y - z * z;
        let w = if ww >= 0.0 { ww } else { 0.0 }.sqrt();
        let ss = scale / s;
        let xf = round_scaled(x, ss);
        let yf = round_scaled(y, ss);
        let zf = round_scaled(z, ss);
        let wf = (w * ss + 0.5) as i32;
        let qc = (qw & 3) as usize;
        let mut out = [0i16; 4];
        for (k, v) in [(1usize, xf), (2, yf), (3, zf), (0, wf)] {
            if let Some(slot) = out.get_mut((qc + k) & 3) {
                *slot = v as i16;
            }
        }
        let [o0, o1, o2, o3] = out.map(i16::to_le_bytes);
        *e = [o0[0], o0[1], o1[0], o1[1], o2[0], o2[1], o3[0], o3[1]];
    }
}

/// `EXPONENTIAL`: each 32-bit word is a signed 24-bit mantissa (low bits) and a signed 8-bit exponent
/// (high byte); the output is the IEEE single `2^e × m`, computed as the extension specifies.
pub fn decode_filter_exponential(data: &mut [u8]) {
    for w in data.as_chunks_mut::<4>().0 {
        let v = u32::from_le_bytes(*w);
        let m = ((v << 8) as i32) >> 8;
        let e = (v as i32) >> 24;
        let scale = f32::from_bits(((e + 127) as u32).wrapping_shl(23));
        let r = scale * m as f32;
        *w = r.to_bits().to_le_bytes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_values() {
        let mut d = Vec::new();
        for (m, e) in [(3i32, 0i32), (-5, 2), (1, -3), (0, 7)] {
            let v = ((e as u32) << 24) | ((m as u32) & 0x00ff_ffff);
            d.extend_from_slice(&v.to_le_bytes());
        }
        decode_filter_exponential(&mut d);
        let got: Vec<f32> = d
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        assert_eq!(got, vec![3.0, -20.0, 0.125, 0.0]);
    }

    #[test]
    fn octahedral_axes() {
        // +z: x = y = 0, z stores 1.0 (127).
        let mut d = vec![0u8, 0, 127, 9];
        decode_filter_octahedral(&mut d, 4);
        assert_eq!(d, vec![0, 0, 127, 9]);
        // +x: x = 127, y = 0, z = 127.
        let mut d = vec![127u8, 0, 127, 0];
        decode_filter_octahedral(&mut d, 4);
        assert_eq!(d, vec![127, 0, 0, 0]);
        let mut d = Vec::new();
        for v in [0i16, 0, 32767, 5] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        decode_filter_octahedral(&mut d, 8);
        assert_eq!(i16::from_le_bytes([d[4], d[5]]), 32767);
        assert_eq!(i16::from_le_bytes([d[6], d[7]]), 5);
    }

    #[test]
    fn quaternion_identity() {
        // Dropped component w (index 3), x = y = z = 0, scale bits set: w reconstructs to 1.
        let mut d = Vec::new();
        for v in [0i16, 0, 0, 0x7ff8 | 3] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        decode_filter_quaternion(&mut d);
        let q: Vec<i16> = d
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes(*c))
            .collect();
        assert_eq!(q, vec![0, 0, 0, 32767]);
    }
}
