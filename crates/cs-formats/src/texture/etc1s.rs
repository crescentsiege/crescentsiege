//! Checked BasisLZ slice framing. Codebooks and BC block conversion use basisu.

use basisu::basislz::{
    amf::ApproxMoveToFront,
    etc1s::{Endpoint, Etc1sTranscoder, Selector},
    etc1s_bc1::convert_etc1s_to_dxt1,
    etc1s_bc4::convert_etc1s_to_dxt5a,
    huffman::{FAST_LOOKUP_BITS, HuffmanDecodingTable},
};

pub(super) fn transcode(
    tables: &Etc1sTranscoder,
    color: &[u8],
    second: Option<&[u8]>,
    (width, height): (u32, u32),
    output: &mut [u8],
) -> Option<()> {
    let mut color = Slice::new(color, tables, width);
    let mut second = second.map(|data| Slice::new(data, tables, width));
    let stride = if second.is_some() { 16 } else { 8 };
    let mut blocks = output.chunks_exact_mut(stride);
    for y in 0..height {
        for x in 0..width {
            let (endpoint, selector) = color.next(x, y)?;
            let output = blocks.next()?;
            let (first, last) = output.split_at_mut(8);
            if let Some(second) = second.as_mut() {
                let (endpoint, selector) = second.next(x, y)?;
                first.copy_from_slice(&convert_etc1s_to_dxt5a(endpoint, selector));
            }
            let dst = if last.is_empty() { first } else { last };
            dst.copy_from_slice(&convert_etc1s_to_dxt1(endpoint, selector, stride == 8));
        }
    }
    if !color.finished() || second.is_some_and(|slice| !slice.finished()) {
        return None;
    }
    Some(())
}

struct Slice<'a> {
    bits: Bits<'a>,
    tables: &'a Etc1sTranscoder,
    history: ApproxMoveToFront,
    above: Vec<usize>,
    next_row_predictors: Vec<u8>,
    above_left: usize,
    prev_endpoint: usize,
    predictor: u8,
    prev_group: u8,
    group_repeats: u32,
    selector_repeats: u32,
}

impl<'a> Slice<'a> {
    fn new(data: &'a [u8], tables: &'a Etc1sTranscoder, width: u32) -> Self {
        Self {
            bits: Bits::new(data),
            tables,
            history: ApproxMoveToFront::new(tables.selector_history_buf_size as usize),
            above: vec![0; width as usize],
            next_row_predictors: vec![0; width.div_ceil(2) as usize],
            above_left: 0,
            prev_endpoint: 0,
            predictor: 0,
            prev_group: 0,
            group_repeats: 0,
            selector_repeats: 0,
        }
    }

    fn next(&mut self, x: u32, y: u32) -> Option<(&'a Endpoint, &'a Selector)> {
        if x.is_multiple_of(2) {
            self.start_block_pair(x, y)?;
        }
        let above = self.above.get_mut(x as usize)?;
        let count = self.tables.endpoints.len();
        let index = match self.predictor & 3 {
            0 if x != 0 => self.prev_endpoint,
            1 if y != 0 => *above,
            2 if x != 0 && y != 0 => self.above_left,
            3 => {
                let delta = self.bits.symbol(&self.tables.delta_endpoint_model)? as usize;
                if delta >= count {
                    return None;
                }
                (self.prev_endpoint + delta) % count
            }
            _ => return None,
        };
        self.predictor >>= 2;
        self.above_left = *above;
        *above = index;
        self.prev_endpoint = index;

        let selector = self.selector()?;
        Some((
            self.tables.endpoints.get(index)?,
            self.tables.selectors.get(selector)?,
        ))
    }

    fn start_block_pair(&mut self, x: u32, y: u32) -> Option<()> {
        let slot = self.next_row_predictors.get_mut(x as usize / 2)?;
        if y.is_multiple_of(2) {
            if self.group_repeats != 0 {
                self.group_repeats -= 1;
            } else {
                let symbol = self.bits.symbol(&self.tables.endpoint_pred_model)?;
                if symbol == 256 {
                    self.group_repeats = self.bits.vlc(4)?.checked_add(2)?;
                } else {
                    self.prev_group = u8::try_from(symbol).ok()?;
                }
            }
            self.predictor = self.prev_group;
            *slot = self.prev_group >> 4;
        } else {
            self.predictor = *slot;
        }
        Some(())
    }

    fn selector(&mut self) -> Option<usize> {
        let count = self.tables.selectors.len();
        let mut symbol = count;
        if self.selector_repeats == 0 {
            symbol = self.bits.symbol(&self.tables.selector_model)? as usize;
            if symbol == count + self.history.size() {
                let run = self.bits.symbol(&self.tables.selector_history_buf_rle_model)?;
                let extra = match run {
                    0..=62 => run,
                    63 => self.bits.vlc(7)?,
                    _ => return None,
                };
                self.selector_repeats = extra.checked_add(3)?;
                symbol = count;
            }
        }
        if self.selector_repeats != 0 {
            self.selector_repeats -= 1;
        }
        if symbol < count {
            self.history.add(symbol as i32);
            return Some(symbol);
        }
        let slot = symbol - count;
        if slot >= self.history.size() {
            return None;
        }
        let selector = self.history.get(slot) as usize;
        self.history.use_index(slot);
        Some(selector)
    }

    fn finished(&self) -> bool {
        self.group_repeats == 0 && self.selector_repeats == 0
    }
}

/// Huffman lookups may inspect zero-padded bits. Consuming a code or run length
/// still requires enough actual bits, and decoded VLC arithmetic is checked.
struct Bits<'a> {
    bytes: &'a [u8],
    buffer: u32,
    buffered: u32,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            buffer: 0,
            buffered: 0,
        }
    }

    fn peek(&mut self, count: u32) -> u32 {
        while self.buffered < count {
            let Some((&byte, rest)) = self.bytes.split_first() else {
                break;
            };
            self.buffer |= u32::from(byte) << self.buffered;
            self.buffered += 8;
            self.bytes = rest;
        }
        self.buffer & ((1 << count) - 1)
    }

    fn consume(&mut self, count: u32) -> Option<()> {
        self.buffered = self.buffered.checked_sub(count)?;
        self.buffer >>= count;
        Some(())
    }

    fn symbol(&mut self, table: &HuffmanDecodingTable) -> Option<u32> {
        let prefix = self.peek(FAST_LOOKUP_BITS);
        let entry = *table.lookup.get(prefix as usize)?;
        let (symbol, length) = if entry >= 0 {
            (entry as u32 & 0xffff, entry as u32 >> 16)
        } else {
            let mut entry = entry;
            let mut len = FAST_LOOKUP_BITS;
            while entry < 0 && len < 16 {
                let bit = self.peek(len + 1) >> len;
                entry = i32::from(*table.tree.get((!entry) as usize + bit as usize)?);
                len += 1;
            }
            (u32::try_from(entry).ok()?, len)
        };
        if length == 0 || u32::from(*table.code_sizes.get(symbol as usize)?) != length {
            return None;
        }
        self.consume(length)?;
        Some(symbol)
    }

    fn vlc(&mut self, chunk: u32) -> Option<u32> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let word = self.peek(chunk + 1);
            self.consume(chunk + 1)?;
            value |= u64::from(word & ((1 << chunk) - 1)) << shift;
            shift += chunk;
            if word >> chunk == 0 {
                return u32::try_from(value).ok();
            }
            if shift >= 32 {
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Bits;

    #[test]
    fn t_tex_05_rejects_overlong_or_truncated_etc1s_variable_codes() {
        for chunk in [4, 7] {
            assert!(Bits::new(&[255; 8]).vlc(chunk).is_none());
            assert!(Bits::new(&[255]).vlc(chunk).is_none());
            assert_eq!(Bits::new(&[0]).vlc(chunk), Some(0));
        }
    }
}
