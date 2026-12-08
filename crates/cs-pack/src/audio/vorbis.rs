//! Vorbis I header checks (Vorbis I specification, section 4.2), run before the decoder sees a source.
//!
//! The decoder's setup parsing panics or allocates without bound on some malformed headers, so
//! `cs-pack build` checks all three header packets here first. The checks
//! follow the specification's "undecodable" conditions and add conservative limits that real
//! encoders stay well inside.

use cs_formats::audio::AudioError;

/// Largest codebook dimension count and entry count the decoder accepts.
const MAX_DIMENSIONS: u32 = 32;
const MAX_ENTRIES: u32 = 128 * 1024;
/// Limits on the decoder's codebook tables across all codebooks of one stream.
const MAX_TOTAL_ENTRIES: u64 = 1 << 20;
const MAX_TOTAL_VQ_VALUES: u64 = 1 << 22;
/// Vorbis I floor 1 X list limit, including its two implicit elements.
const MAX_FLOOR1_VALUES: usize = 65;

type Result<T> = std::result::Result<T, AudioError>;

/// Check the identification, comment and setup header packets.
pub(super) fn check_headers(ident: &[u8], comment: &[u8], setup: &[u8]) -> Result<()> {
    let channels = check_identification(ident)?;
    check_comment(comment)?;
    check_setup(setup, channels)
}

fn invalid(what: &'static str) -> AudioError {
    AudioError::Invalid(what)
}

/// Check the identification header and return its channel count.
fn check_identification(packet: &[u8]) -> Result<u8> {
    let what = "Vorbis identification header";
    let &[
        1,
        b'v',
        b'o',
        b'r',
        b'b',
        b'i',
        b's',
        v0,
        v1,
        v2,
        v3,
        channels,
        r0,
        r1,
        r2,
        r3,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        block_sizes,
        framing,
    ] = packet
    else {
        return Err(invalid(what));
    };
    if u32::from_le_bytes([v0, v1, v2, v3]) != 0 || framing != 1 {
        return Err(invalid(what));
    }
    if !(1..=2).contains(&channels) {
        return Err(AudioError::Channels(channels.into()));
    }
    let rate = u32::from_le_bytes([r0, r1, r2, r3]);
    let (short, long) = (block_sizes & 0x0f, block_sizes >> 4);
    if rate == 0 || !(6..=13).contains(&short) || !(6..=13).contains(&long) || short > long {
        return Err(invalid(what));
    }
    Ok(channels)
}

fn check_comment(packet: &[u8]) -> Result<()> {
    let what = "Vorbis comment header";
    let mut rest = packet.strip_prefix(b"\x03vorbis").ok_or(invalid(what))?;
    let field = |rest: &mut &[u8]| -> Result<()> {
        let (length, tail) = rest.split_first_chunk::<4>().ok_or(invalid(what))?;
        let length = usize::try_from(u32::from_le_bytes(*length)).map_err(|_| invalid(what))?;
        *rest = tail.get(length..).ok_or(invalid(what))?;
        Ok(())
    };
    field(&mut rest)?; // vendor string
    let (count, tail) = rest.split_first_chunk::<4>().ok_or(invalid(what))?;
    rest = tail;
    for _ in 0..u32::from_le_bytes(*count) {
        field(&mut rest)?;
    }
    match rest.first() {
        Some(byte) if byte & 1 == 1 => Ok(()),
        _ => Err(invalid(what)),
    }
}

/// LSb-first bit reader over a packet (Vorbis I section 2.1).
struct Bits<'a> {
    bytes: &'a [u8],
    position: u64,
}

impl Bits<'_> {
    fn read(&mut self, count: u32) -> Result<u32> {
        let mut value = 0_u32;
        for bit in 0..count {
            let byte = usize::try_from(self.position / 8)
                .ok()
                .and_then(|index| self.bytes.get(index))
                .ok_or(AudioError::Truncated("Vorbis setup header"))?;
            value |= u32::from((byte >> (self.position % 8)) & 1) << bit;
            self.position += 1;
        }
        Ok(value)
    }

    fn flag(&mut self) -> Result<bool> {
        Ok(self.read(1)? == 1)
    }

    fn skip(&mut self, count: u64) -> Result<()> {
        let end = self.position.saturating_add(count);
        if end > (self.bytes.len() as u64).saturating_mul(8) {
            return Err(AudioError::Truncated("Vorbis setup header"));
        }
        self.position = end;
        Ok(())
    }
}

fn ilog(value: u32) -> u32 {
    u32::BITS - value.leading_zeros()
}

/// A codebook's entry count and whether it has a VQ lookup table.
struct Codebook {
    entries: u32,
    dimensions: u32,
    vq: bool,
}

fn check_setup(packet: &[u8], channels: u8) -> Result<()> {
    let bytes = packet
        .strip_prefix(b"\x05vorbis")
        .ok_or(invalid("Vorbis setup header"))?;
    let mut bits = Bits { bytes, position: 0 };

    let mut codebooks = Vec::new();
    let (mut total_entries, mut total_vq_values) = (0_u64, 0_u64);
    for _ in 0..=bits.read(8)? {
        let book = codebook(&mut bits)?;
        total_entries += u64::from(book.entries);
        if book.vq {
            total_vq_values += u64::from(book.entries) * u64::from(book.dimensions);
        }
        if total_entries > MAX_TOTAL_ENTRIES || total_vq_values > MAX_TOTAL_VQ_VALUES {
            return Err(invalid("Vorbis codebook size"));
        }
        codebooks.push(book);
    }
    let books = u32::try_from(codebooks.len()).map_err(|_| invalid("Vorbis codebook count"))?;

    for _ in 0..=bits.read(6)? {
        if bits.read(16)? != 0 {
            return Err(invalid("Vorbis time domain transform"));
        }
    }

    let floors = bits.read(6)? + 1;
    for _ in 0..floors {
        match bits.read(16)? {
            1 => floor1(&mut bits, books)?,
            // Floor 0 is obsolete: encoders have not written it since Vorbis 1.0 (2002).
            0 => return Err(invalid("Vorbis floor type 0 (unsupported; re-encode the source)")),
            _ => return Err(invalid("Vorbis floor type")),
        }
    }

    let residues = bits.read(6)? + 1;
    for _ in 0..residues {
        if bits.read(16)? > 2 {
            return Err(invalid("Vorbis residue type"));
        }
        let begin = bits.read(24)?;
        let end = bits.read(24)?;
        bits.read(24)?; // partition size - 1
        let classifications = bits.read(6)? + 1;
        let classbook = book(&mut bits, books)?;
        if end < begin {
            return Err(invalid("Vorbis residue range"));
        }
        // The classbook's entries must cover every combination of classifications.
        let classbook = codebooks
            .get(classbook as usize)
            .ok_or(invalid("Vorbis codebook number"))?;
        let combinations = (0..classbook.dimensions)
            .try_fold(1_u32, |product, _| product.checked_mul(classifications))
            .filter(|&combinations| combinations <= classbook.entries);
        if combinations.is_none() {
            return Err(invalid("Vorbis residue classbook"));
        }
        let mut cascades = Vec::new();
        for _ in 0..classifications {
            let low = bits.read(3)?;
            let high = if bits.flag()? { bits.read(5)? } else { 0 };
            cascades.push((high << 3) | low);
        }
        for cascade in cascades {
            for _ in 0..cascade.count_ones() {
                let index = book(&mut bits, books)?;
                if !codebooks.get(index as usize).is_some_and(|book| book.vq) {
                    return Err(invalid("Vorbis residue codebook"));
                }
            }
        }
    }

    let mappings = bits.read(6)? + 1;
    for _ in 0..mappings {
        if bits.read(16)? != 0 {
            return Err(invalid("Vorbis mapping type"));
        }
        let submaps = if bits.flag()? { bits.read(4)? + 1 } else { 1 };
        if bits.flag()? {
            let channel_bits = ilog(u32::from(channels) - 1);
            for _ in 0..=bits.read(8)? {
                let magnitude = bits.read(channel_bits)?;
                let angle = bits.read(channel_bits)?;
                if magnitude == angle || magnitude >= u32::from(channels) || angle >= u32::from(channels) {
                    return Err(invalid("Vorbis channel coupling"));
                }
            }
        }
        if bits.read(2)? != 0 {
            return Err(invalid("Vorbis mapping reserved bits"));
        }
        if submaps > 1 {
            for _ in 0..channels {
                if bits.read(4)? >= submaps {
                    return Err(invalid("Vorbis channel multiplex"));
                }
            }
        }
        for _ in 0..submaps {
            bits.read(8)?; // unused time configuration
            if bits.read(8)? >= floors || bits.read(8)? >= residues {
                return Err(invalid("Vorbis mapping submap"));
            }
        }
    }

    for _ in 0..=bits.read(6)? {
        bits.flag()?; // block flag
        if bits.read(16)? != 0 || bits.read(16)? != 0 || bits.read(8)? >= mappings {
            return Err(invalid("Vorbis mode"));
        }
    }
    if !bits.flag()? {
        return Err(invalid("Vorbis setup header framing"));
    }
    Ok(())
}

fn book(bits: &mut Bits<'_>, books: u32) -> Result<u32> {
    let book = bits.read(8)?;
    if book < books {
        Ok(book)
    } else {
        Err(invalid("Vorbis codebook number"))
    }
}

fn floor1(bits: &mut Bits<'_>, books: u32) -> Result<()> {
    let partition_classes = (0..bits.read(5)?)
        .map(|_| bits.read(4))
        .collect::<Result<Vec<_>>>()?;
    let class_count = partition_classes.iter().max().map_or(0, |&class| class + 1);
    let mut class_dimensions = Vec::new();
    for _ in 0..class_count {
        class_dimensions.push(bits.read(3)? + 1);
        let subclass_bits = bits.read(2)?;
        if subclass_bits != 0 {
            book(bits, books)?; // master book
        }
        for _ in 0..1 << subclass_bits {
            // Subclass book numbers are stored plus one, with zero meaning none.
            if bits.read(8)? > books {
                return Err(invalid("Vorbis codebook number"));
            }
        }
    }
    bits.read(2)?; // multiplier
    let range_bits = bits.read(4)?;
    let mut x_list = vec![0, 1 << range_bits];
    for class in partition_classes {
        let dimensions = class_dimensions
            .get(class as usize)
            .ok_or(invalid("Vorbis floor 1 class"))?;
        for _ in 0..*dimensions {
            x_list.push(bits.read(range_bits)?);
        }
        if x_list.len() > MAX_FLOOR1_VALUES {
            return Err(invalid("Vorbis floor 1 X list length"));
        }
    }
    x_list.sort_unstable();
    if x_list.windows(2).any(|pair| pair.first() == pair.last()) {
        return Err(invalid("Vorbis floor 1 X list values"));
    }
    Ok(())
}

fn codebook(bits: &mut Bits<'_>) -> Result<Codebook> {
    let what = "Vorbis codebook";
    if bits.read(24)? != 0x56_4342 {
        return Err(invalid("Vorbis codebook sync pattern"));
    }
    let dimensions = bits.read(16)?;
    let entries = bits.read(24)?;
    if !(1..=MAX_DIMENSIONS).contains(&dimensions) || !(1..=MAX_ENTRIES).contains(&entries) {
        return Err(invalid("Vorbis codebook size"));
    }
    if bits.flag()? {
        // Length-ordered codeword lengths.
        let mut length = bits.read(5)? + 1;
        let mut entry = 0;
        while entry < entries {
            if length > 32 {
                return Err(invalid(what));
            }
            entry += bits.read(ilog(entries - entry))?;
            if entry > entries {
                return Err(invalid(what));
            }
            length += 1;
        }
    } else if bits.flag()? {
        // Sparse codeword lengths.
        for _ in 0..entries {
            if bits.flag()? {
                bits.read(5)?;
            }
        }
    } else {
        bits.skip(u64::from(entries) * 5)?;
    }

    let lookup = bits.read(4)?;
    let values = match lookup {
        0 => {
            return Ok(Codebook {
                entries,
                dimensions,
                vq: false,
            });
        }
        1 => lookup1_values(entries, dimensions)?,
        2 => entries * dimensions,
        _ => return Err(invalid("Vorbis codebook lookup type")),
    };
    bits.skip(64)?; // minimum and delta values
    let value_bits = bits.read(4)? + 1;
    bits.flag()?; // sequence flag
    bits.skip(u64::from(values) * u64::from(value_bits))?;
    Ok(Codebook {
        entries,
        dimensions,
        vq: true,
    })
}

/// The greatest `value` with `value.pow(dimensions) <= entries` (Vorbis I section 9.2.3).
///
/// The decoder computes this in `f32` and asserts the result without overflow checks. Use the
/// same computation and refuse a codebook where it is not exact or where `(value + 1).pow(dimensions)`
/// overflows `u32`, so the decoder's assertions hold.
fn lookup1_values(entries: u32, dimensions: u32) -> Result<u32> {
    let value = (entries as f32).powf(1.0 / dimensions as f32).floor() as u32;
    let fits = value
        .checked_pow(dimensions)
        .is_some_and(|power| power <= entries);
    let exceeds = value
        .checked_add(1)
        .and_then(|next| next.checked_pow(dimensions))
        .is_some_and(|power| power > entries);
    if fits && exceeds {
        Ok(value)
    } else {
        Err(invalid("Vorbis codebook lookup values"))
    }
}

#[cfg(test)]
mod tests {
    use ogg::writing::{PacketWriteEndInfo, PacketWriter};

    use super::*;
    use crate::audio::{AudioSource, encode_opus};

    #[derive(Default)]
    struct BitWriter {
        bytes: Vec<u8>,
        bits: u32,
    }

    impl BitWriter {
        fn put(&mut self, value: u32, count: u32) -> &mut Self {
            for bit in 0..count {
                if self.bits.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                *self.bytes.last_mut().unwrap() |= (((value >> bit) & 1) as u8) << (self.bits % 8);
                self.bits += 1;
            }
            self
        }
    }

    fn ident(channels: u8) -> Vec<u8> {
        let mut packet = b"\x01vorbis".to_vec();
        packet.extend(0_u32.to_le_bytes());
        packet.push(channels);
        packet.extend(8000_u32.to_le_bytes());
        packet.extend([0; 12]);
        packet.extend([0x88, 1]);
        packet
    }

    fn comment(vendor_length: u32) -> Vec<u8> {
        let mut packet = b"\x03vorbis".to_vec();
        packet.extend(vendor_length.to_le_bytes());
        packet.extend(0_u32.to_le_bytes());
        packet.push(1);
        packet
    }

    /// The smallest useful setup: one scalar or VQ codebook, floor 1, residue 0, one mapping and mode.
    struct Setup {
        dimensions: u32,
        entries: u32,
        lookup: u32,
        floor_type: u32,
        floor_x: Option<u32>,
    }

    const SETUP: Setup = Setup {
        dimensions: 1,
        entries: 2,
        lookup: 0,
        floor_type: 1,
        floor_x: None,
    };

    impl Setup {
        fn packet(&self) -> Vec<u8> {
            let mut bits = BitWriter::default();
            bits.put(0, 8)
                .put(0x56_4342, 24)
                .put(self.dimensions, 16)
                .put(self.entries, 24);
            bits.put(0, 2); // dense lengths, all 1 bit
            for _ in 0..self.entries {
                bits.put(0, 5);
            }
            bits.put(self.lookup, 4);
            if self.lookup != 0 {
                bits.put(0, 32).put(0, 32).put(0, 4).put(0, 1);
                // Write enough one-bit multiplicands for either lookup type.
                for _ in 0..self.entries * self.dimensions {
                    bits.put(0, 1);
                }
            }
            bits.put(0, 6).put(0, 16); // time domain transforms
            bits.put(0, 6).put(self.floor_type, 16);
            match self.floor_x {
                None => bits.put(0, 5).put(0, 2).put(4, 4),
                // One partition of class 0 (one dimension, no subclasses) with this X value.
                Some(x) => bits
                    .put(1, 5)
                    .put(0, 4)
                    .put(0, 3)
                    .put(0, 2)
                    .put(0, 8)
                    .put(0, 2)
                    .put(4, 4)
                    .put(x, 4),
            };
            bits.put(0, 6)
                .put(0, 16)
                .put(0, 24)
                .put(0, 24)
                .put(0, 24)
                .put(0, 6)
                .put(0, 8);
            bits.put(0, 3).put(0, 1); // residue cascade
            bits.put(0, 6)
                .put(0, 16)
                .put(0, 1)
                .put(0, 1)
                .put(0, 2)
                .put(0, 8)
                .put(0, 8)
                .put(0, 8);
            bits.put(0, 6).put(0, 1).put(0, 16).put(0, 16).put(0, 8);
            bits.put(1, 1); // framing
            let mut packet = b"\x05vorbis".to_vec();
            packet.extend(bits.bytes);
            packet
        }
    }

    fn stream(ident: &[u8], comment: &[u8], setup: &[u8]) -> Vec<u8> {
        let mut writer = PacketWriter::new(Vec::new());
        writer
            .write_packet(ident.to_vec(), 7, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        writer
            .write_packet(comment.to_vec(), 7, PacketWriteEndInfo::NormalPacket, 0)
            .unwrap();
        writer
            .write_packet(setup.to_vec(), 7, PacketWriteEndInfo::EndPage, 0)
            .unwrap();
        for (index, end) in [
            PacketWriteEndInfo::NormalPacket,
            PacketWriteEndInfo::NormalPacket,
            PacketWriteEndInfo::EndStream,
        ]
        .into_iter()
        .enumerate()
        {
            // Audio packet, mode 0, floor unused: 128 silent frames per packet after the first.
            writer.write_packet(vec![0], 7, end, 128 * index as u64).unwrap();
        }
        writer.into_inner()
    }

    fn encode(bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
        encode_opus(bytes, &"x.ogg".parse().unwrap(), AudioSource::Vorbis, 32)
            .map_err(|error| error.to_string())
    }

    #[test]
    fn t_auf_01_minimal_vorbis_stream_passes_the_header_checks() {
        let setup = SETUP.packet();
        check_headers(&ident(1), &comment(0), &setup).unwrap();
        // The decoder accepts the same stream; it decodes to silence.
        let opus = encode(&stream(&ident(1), &comment(0), &setup)).unwrap();
        let header = cs_formats::audio::validate(&opus).unwrap();
        assert_eq!(header.frames, Some(256 * 6));
    }

    /// Fuzz regression (crash-06dd3544): a lookup type 1 codebook with 2050 dimensions and 169
    /// entries overflowed `pow` in the decoder's setup parsing.
    #[test]
    fn t_auf_01_fuzz_lookup1_overflow_is_an_error() {
        let setup = Setup {
            dimensions: 2050,
            entries: 169,
            lookup: 1,
            ..SETUP
        };
        let error = encode(&stream(&ident(1), &comment(0), &setup.packet())).unwrap_err();
        assert_eq!(error, "invalid Vorbis codebook size");
    }

    #[test]
    fn t_auf_01_malformed_vorbis_headers_are_errors() {
        let cases = [
            (
                Setup {
                    dimensions: 32,
                    entries: 1,
                    lookup: 1,
                    ..SETUP
                },
                "invalid Vorbis codebook lookup values",
            ),
            (
                Setup {
                    dimensions: 1,
                    entries: MAX_ENTRIES + 1,
                    ..SETUP
                },
                "invalid Vorbis codebook size",
            ),
            (
                Setup {
                    dimensions: 0,
                    ..SETUP
                },
                "invalid Vorbis codebook size",
            ),
            (
                Setup {
                    floor_type: 0,
                    ..SETUP
                },
                "invalid Vorbis floor type 0 (unsupported; re-encode the source)",
            ),
            (
                Setup {
                    floor_x: Some(0),
                    ..SETUP
                },
                "invalid Vorbis floor 1 X list values",
            ),
        ];
        for (setup, expected) in cases {
            let error = encode(&stream(&ident(1), &comment(0), &setup.packet())).unwrap_err();
            assert_eq!(error, expected);
        }
        let setup = SETUP.packet();
        let error = encode(&stream(&ident(1), &comment(u32::MAX), &setup)).unwrap_err();
        assert_eq!(error, "invalid Vorbis comment header");
        let error = encode(&stream(&ident(3), &comment(0), &setup)).unwrap_err();
        assert_eq!(error, "audio asset must have one or two channels, found 3");
        let truncated = &setup[..setup.len() - 2];
        let error = encode(&stream(&ident(1), &comment(0), truncated)).unwrap_err();
        assert_eq!(error, "truncated Vorbis setup header");
    }

    #[test]
    fn lookup1_values_match_the_specification() {
        for (entries, dimensions, values) in [
            (6561, 8, 3),
            (625, 4, 5),
            (441, 2, 21),
            (1, 1, 1),
            (MAX_ENTRIES, 1, MAX_ENTRIES),
        ] {
            assert_eq!(lookup1_values(entries, dimensions).unwrap(), values);
        }
        assert!(lookup1_values(1, 32).is_err());
    }

    #[test]
    fn total_codebook_size_is_bounded() {
        // Each codebook takes a few bytes but 16 x 128 Ki VQ values (8 MiB) in the decoder;
        // 256 of them would need 2 GiB.
        let mut bits = BitWriter::default();
        bits.put(255, 8);
        for _ in 0..256 {
            // Length-ordered: all entries 1 bit long. Lookup type 1 has two one-bit values.
            bits.put(0x56_4342, 24)
                .put(16, 16)
                .put(MAX_ENTRIES, 24)
                .put(1, 1)
                .put(0, 5)
                .put(MAX_ENTRIES, 18);
            bits.put(1, 4).put(0, 32).put(0, 32).put(0, 4).put(0, 1).put(0, 2);
        }
        let mut packet = b"\x05vorbis".to_vec();
        packet.extend(bits.bytes);
        assert_eq!(check_setup(&packet, 1), Err(invalid("Vorbis codebook size")));
    }
}
