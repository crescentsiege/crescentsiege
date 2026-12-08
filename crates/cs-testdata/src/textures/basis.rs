//! Pure-Rust deterministic Basis Universal (UASTC and BasisLZ ETC1S) block/stream builders
//! for synthetic test textures.

/// UASTC solid-color mode (mode 8): 5-bit mode code `0x17` followed by 4 RGBA8 bytes.
pub(crate) fn uastc_solid_block(rgba: [u8; 4]) -> [u8; 16] {
    let mut block = [0u8; 16];
    let mut writer = BitWriter::new();
    // MODE_HUFF_CODES[8] = [0x17, 5] (UASTC solid-color mode).
    writer.put(0x17, 5);
    for channel in rgba {
        writer.put(u32::from(channel), 8);
    }
    let bytes = writer.finish();
    for (dst, src) in block.iter_mut().zip(bytes) {
        *dst = src;
    }
    block
}

/// Builds a UASTC level (16 bytes per 4×4 block) with a per-block colour pattern.
pub(crate) fn uastc_level(width: u32, height: u32, with_alpha: bool, level: u32) -> Vec<u8> {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    let mut out = Vec::with_capacity((bx * by * 16) as usize);
    for y in 0..by {
        for x in 0..bx {
            let r = ((x * 97 + level * 41 + 48) % 256) as u8;
            let g = ((y * 113 + level * 29 + 80) % 256) as u8;
            let b = (((x + y) * 73 + 140) % 256) as u8;
            let a = if with_alpha {
                if (x + y) % 2 == 0 { 220 } else { 96 }
            } else {
                255
            };
            out.extend_from_slice(&uastc_solid_block([r, g, b, a]));
        }
    }
    out
}

/// Encoded BasisLZ ETC1S global data and per-level slice bytes.
pub(crate) struct Etc1sEncoded {
    pub(crate) global_data: Vec<u8>,
    pub(crate) levels: Vec<Vec<u8>>,
}

/// Builds a deterministic BasisLZ ETC1S texture payload (RGB or RGBA) with the requested
/// mip chain (1 to N levels, 2D single image).
pub(crate) fn encode_etc1s(width: u32, height: u32, mip_count: u32, with_alpha: bool) -> Etc1sEncoded {
    // 4 distinct 5-bit RGB endpoints and 2 raw selector patterns.
    const ENDPOINTS: [([u8; 3], u8); 4] = [
        ([28, 10, 8], 2),  // warm coral
        ([6, 22, 24], 2),  // cool teal
        ([26, 24, 6], 1),  // warm gold
        ([12, 10, 26], 3), // deep indigo
    ];
    const SELECTORS: [[u8; 4]; 2] = [
        [0x00, 0x00, 0x00, 0x00], // uniform selector 0
        [0x55, 0xAA, 0x55, 0xAA], // alternating checkerboard selectors
    ];

    let endpoints_data = build_endpoints_stream(&ENDPOINTS);
    let selectors_data = build_selectors_stream(&SELECTORS);
    let tables_data = build_tables_stream();

    let mut global_data = Vec::new();
    global_data.extend_from_slice(&(ENDPOINTS.len() as u16).to_le_bytes());
    global_data.extend_from_slice(&(SELECTORS.len() as u16).to_le_bytes());
    global_data.extend_from_slice(&(endpoints_data.len() as u32).to_le_bytes());
    global_data.extend_from_slice(&(selectors_data.len() as u32).to_le_bytes());
    global_data.extend_from_slice(&(tables_data.len() as u32).to_le_bytes());
    global_data.extend_from_slice(&0u32.to_le_bytes()); // extended_bytes = 0

    let mut levels = Vec::with_capacity(mip_count as usize);
    for level in 0..mip_count {
        let lw = (width >> level).max(1);
        let lh = (height >> level).max(1);
        let bx = lw.div_ceil(4);
        let by = lh.div_ceil(4);
        let color_slice = build_slice(bx, by, level, false);
        let color_len = color_slice.len() as u32;
        if with_alpha {
            let alpha_slice = build_slice(bx, by, level, true);
            let alpha_len = alpha_slice.len() as u32;
            // KTX2 BasisLZ image descriptor: flags, rgb_ofs, rgb_len, alpha_ofs, alpha_len
            for field in [0u32, 0, color_len, color_len, alpha_len] {
                global_data.extend_from_slice(&field.to_le_bytes());
            }
            let mut combined = Vec::with_capacity(color_slice.len() + alpha_slice.len());
            combined.extend_from_slice(&color_slice);
            combined.extend_from_slice(&alpha_slice);
            levels.push(combined);
        } else {
            for field in [0u32, 0, color_len, 0, 0] {
                global_data.extend_from_slice(&field.to_le_bytes());
            }
            levels.push(color_slice);
        }
    }

    global_data.extend_from_slice(&endpoints_data);
    global_data.extend_from_slice(&selectors_data);
    global_data.extend_from_slice(&tables_data);

    Etc1sEncoded { global_data, levels }
}

/// Transmission order of code-length Huffman codes in BasisLZ.
const SORTED_CL_CODES: [u8; 21] = [
    17, 18, 19, 20, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15, 16,
];

fn build_endpoints_stream(endpoints: &[([u8; 3], u8)]) -> Vec<u8> {
    let mut w = BitWriter::new();
    // m0, m1, m2: uniform 32-symbol tables (5 bits each, covering all mod-32 deltas).
    for _ in 0..3 {
        write_uniform_huffman(&mut w, 32, 5);
    }
    // im: uniform 8-symbol table (3 bits each, covering all mod-8 intensity deltas).
    write_uniform_huffman(&mut w, 8, 3);
    // grayscale = false (0)
    w.put(0, 1);

    let mut prev_color = [16u8; 3];
    let mut prev_inten = 0u8;
    for &(color, inten) in endpoints {
        let idelta = (inten.wrapping_sub(prev_inten)) & 7;
        w.put(reverse_bits(u32::from(idelta), 3), 3);
        prev_inten = inten;
        for (c, prev) in color.into_iter().zip(&mut prev_color) {
            let delta = (c.wrapping_sub(*prev)) & 31;
            w.put(reverse_bits(u32::from(delta), 5), 5);
            *prev = c;
        }
    }
    w.finish()
}

fn build_selectors_stream(selectors: &[[u8; 4]]) -> Vec<u8> {
    let mut w = BitWriter::new();
    // global = 0, hybrid = 0, used_raw = 1
    w.put(0, 1);
    w.put(0, 1);
    w.put(1, 1);
    for sel in selectors {
        for &byte in sel {
            w.put(u32::from(byte), 8);
        }
    }
    w.finish()
}

fn build_tables_stream() -> Vec<u8> {
    let mut w = BitWriter::new();
    // endpoint_pred_model: single-symbol table for symbol 255 (all 4 predictors = 3: explicit delta).
    write_single_symbol_huffman(&mut w, 255);
    // delta_endpoint_model: uniform 4-symbol table (2 bits each).
    write_uniform_huffman(&mut w, 4, 2);
    // selector_model: uniform 2-symbol table (1 bit each).
    write_uniform_huffman(&mut w, 2, 1);
    // selector_history_buf_rle_model: single-symbol table for symbol 0.
    write_single_symbol_huffman(&mut w, 0);
    // selector_history_buf_size: 1 (must be non-zero, 13 bits).
    w.put(1, 13);
    w.finish()
}

fn build_slice(bx: u32, by: u32, level: u32, is_alpha: bool) -> Vec<u8> {
    let mut w = BitWriter::new();
    let mut prev_ep = 0u32;
    for y in 0..by {
        for x in 0..bx {
            if x.is_multiple_of(2) && y.is_multiple_of(2) {
                // Predictor symbol 255 (single-symbol table -> bit 0, length 1).
                w.put(0, 1);
            }
            let target_ep = if is_alpha {
                (x + y + level) & 3
            } else {
                (x + 2 * y + level) & 3
            };
            let delta = (target_ep + 4 - prev_ep) & 3;
            w.put(reverse_bits(delta, 2), 2);
            prev_ep = target_ep;

            let target_sel = (x ^ y) & 1;
            w.put(target_sel, 1);
        }
    }
    w.finish()
}

/// Writes a Huffman table where all `count` symbols `0..count` have the exact code length `bits`.
fn write_uniform_huffman(w: &mut BitWriter, count: u32, bits: u8) {
    w.put(count, 14);
    let pos = SORTED_CL_CODES.iter().position(|&c| c == bits).unwrap_or(0);
    let num_cl = (pos + 1) as u32;
    w.put(num_cl, 5);
    for i in 0..=pos {
        // Single-symbol code-length table: only `bits` has code length 1 (encoded as bit 0).
        w.put(u32::from(i == pos), 3);
    }
    for _ in 0..count {
        w.put(0, 1);
    }
}

/// Writes a single-symbol Huffman table where only `symbol` has code length 1 (encoded as bit 0).
fn write_single_symbol_huffman(w: &mut BitWriter, symbol: u32) {
    let total = symbol + 1;
    w.put(total, 14);
    if symbol == 0 {
        // Only length 1 is used (index 18 in SORTED_CL_CODES).
        let pos_1 = SORTED_CL_CODES.iter().position(|&c| c == 1).unwrap_or(0);
        w.put((pos_1 + 1) as u32, 5);
        for i in 0..=pos_1 {
            w.put(u32::from(i == pos_1), 3);
        }
        w.put(0, 1);
    } else {
        // Both length 0 (symbol 0 -> bit 0) and length 1 (symbol 1 -> bit 1) are used.
        let pos_0 = SORTED_CL_CODES.iter().position(|&c| c == 0).unwrap_or(0);
        let pos_1 = SORTED_CL_CODES.iter().position(|&c| c == 1).unwrap_or(0);
        let max_pos = pos_0.max(pos_1);
        w.put((max_pos + 1) as u32, 5);
        for i in 0..=max_pos {
            w.put(u32::from(i == pos_0 || i == pos_1), 3);
        }
        // In canonical Huffman with lengths [code_len(0)=1, code_len(1)=1]:
        // symbol 0 gets code 0, symbol 1 gets code 1.
        for _ in 0..symbol {
            w.put(0, 1);
        }
        w.put(1, 1);
    }
}

fn reverse_bits(mut value: u32, count: u32) -> u32 {
    let mut rev = 0u32;
    for _ in 0..count {
        rev = (rev << 1) | (value & 1);
        value >>= 1;
    }
    rev
}

struct BitWriter {
    bytes: Vec<u8>,
    buf: u64,
    bits: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            buf: 0,
            bits: 0,
        }
    }

    fn put(&mut self, value: u32, count: u32) {
        let mask = if count == 32 {
            u64::from(u32::MAX)
        } else {
            (1u64 << count) - 1
        };
        self.buf |= (u64::from(value) & mask) << self.bits;
        self.bits += count;
        while self.bits >= 8 {
            self.bytes.push((self.buf & 0xff) as u8);
            self.buf >>= 8;
            self.bits -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 || self.bytes.is_empty() {
            self.bytes.push((self.buf & 0xff) as u8);
        }
        self.bytes
    }
}
