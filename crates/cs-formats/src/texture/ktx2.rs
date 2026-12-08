use super::{
    Error, MAX_ASSET_BYTES, MAX_DIMENSION, MAX_FACES, MAX_LAYERS, MAX_LEVELS, MAX_METADATA_BYTES, Payload,
    Result, SourceLevel, Supercompression, Texture, TextureInfo, TextureShape, asset_size, basis, dfd,
    level_bytes, metadata, prepare,
};

pub(super) const IDENTIFIER: [u8; 12] = *b"\xabKTX 20\xbb\r\n\x1a\n";
pub(super) const HEADER_BYTES: usize = 80;
pub(super) const LEVEL_ENTRY_BYTES: usize = 24;

pub(super) struct Reader<'a> {
    pub bytes: &'a [u8],
    context: &'static str,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8], context: &'static str) -> Self {
        Self { bytes, context }
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let Some((field, rest)) = self.bytes.split_first_chunk() else {
            return Err(Error::Container(self.context));
        };
        self.bytes = rest;
        Ok(*field)
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }
}

pub(super) fn take<'a>(bytes: &mut &'a [u8], len: usize, context: &'static str) -> Result<&'a [u8]> {
    let (data, rest) = bytes.split_at_checked(len).ok_or(Error::Container(context))?;
    *bytes = rest;
    Ok(data)
}

pub(super) fn padding(bytes: &[u8]) -> Result<()> {
    if bytes.iter().any(|&byte| byte != 0) {
        return Err(Error::Container("nonzero padding"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Section {
    offset: u64,
    length: u64,
}

impl Section {
    fn read32(reader: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            offset: reader.u32()?.into(),
            length: reader.u32()?.into(),
        })
    }

    fn read64(reader: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            offset: reader.u64()?,
            length: reader.u64()?,
        })
    }

    fn bytes<'a>(
        self,
        bytes: &'a [u8],
        next: &mut usize,
        alignment: usize,
        context: &'static str,
    ) -> Result<&'a [u8]> {
        if self.length == 0 {
            if self.offset != 0 {
                return Err(Error::Container(context));
            }
            return Ok(&[]);
        }
        let start = next.next_multiple_of(alignment);
        if self.offset != start as u64 || self.length > MAX_ASSET_BYTES as u64 {
            return Err(Error::Container(context));
        }
        let end = start + self.length as usize;
        padding(bytes.get(*next..start).ok_or(Error::Container(context))?)?;
        let data = bytes.get(start..end).ok_or(Error::Container(context))?;
        *next = end;
        Ok(data)
    }
}

pub(super) fn check_shape(width: u32, height: u32, shape: TextureShape, levels: u32) -> Result<()> {
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(Error::Limit("dimension"));
    }
    if shape.array_layers() > MAX_LAYERS {
        return Err(Error::Limit("layer count"));
    }
    if levels > MAX_LEVELS {
        return Err(Error::Limit("level count"));
    }
    if width == 0 || height == 0 || shape == (TextureShape::D2Array { layers: 0 }) {
        return Err(Error::Container("invalid 2D dimensions or array layer count"));
    }
    if shape == TextureShape::Cube && width != height {
        return Err(Error::Container("cubemap faces must be square"));
    }
    if levels == 0 || levels > width.max(height).ilog2() + 1 {
        return Err(Error::Container(
            "invalid mip level count for the texture dimensions",
        ));
    }
    Ok(())
}

pub(super) fn check_scheme(payload: Payload, scheme: Supercompression) -> Result<()> {
    if matches!(payload, Payload::Etc1s(_)) != (scheme == Supercompression::BasisLz) {
        return Err(Error::Container(
            "BasisLZ is required for ETC1S and reserved for that payload",
        ));
    }
    Ok(())
}

pub(super) fn dimensions(width: u32, height: u32, index: u32) -> (u32, u32) {
    ((width >> index).max(1), (height >> index).max(1))
}

pub(super) fn level_alignment(payload: Payload, scheme: Supercompression) -> usize {
    if scheme == Supercompression::None {
        // All supported texel block sizes are powers of two, so lcm(n, 4) = max(n, 4).
        payload.block_layout().2.max(4) as usize
    } else {
        1
    }
}

pub(super) fn check_level_totals(info: TextureInfo<'_>, levels: u32) -> Result<()> {
    let layout = info.payload.block_layout();
    let mut total = 0u64;
    let mut upload_total = 0u64;
    let format = prepare::target_format(info.payload, super::DeviceCaps::default())?;
    for index in 0..levels {
        let (width, height) = dimensions(info.width, info.height, index);
        total += level_bytes(layout, width, height, info.shape)? as u64;
        upload_total += level_bytes(format.block_layout(), width, height, info.shape)? as u64;
    }
    asset_size(total)?;
    asset_size(upload_total)?;
    Ok(())
}

/// Parse the container and validate metadata, layout, level sizes and BasisLZ slice ranges.
/// Level bitstreams remain borrowed. Use [validate] to check every compressed bitstream.
pub fn read(bytes: &[u8]) -> Result<Texture<'_>> {
    asset_size(bytes.len() as u64)?;
    let mut header = Reader::new(bytes, "header is truncated");
    if header.array::<12>()? != IDENTIFIER {
        return Err(Error::Container("identifier is invalid"));
    }
    let vk = header.u32()?;
    let type_size = header.u32()?;
    let width = header.u32()?;
    let height = header.u32()?;
    let depth = header.u32()?;
    let layers = header.u32()?;
    let faces = header.u32()?;
    let declared_levels = header.u32()?;
    let count = declared_levels.max(1);
    if faces > MAX_FACES {
        return Err(Error::Limit("face count"));
    }
    let shape = match (depth, layers, faces) {
        (0, 0, 1) => TextureShape::D2,
        (0, layers, 1) => TextureShape::D2Array { layers },
        (0, 0, 6) => TextureShape::Cube,
        _ => {
            return Err(Error::Container(
                "expected a 2D texture, 2D array, or non-array cubemap",
            ));
        }
    };
    check_shape(width, height, shape, count)?;

    let supercompression = match header.u32()? {
        0 => Supercompression::None,
        1 => Supercompression::BasisLz,
        2 => Supercompression::Zstd,
        scheme => return Err(Error::Compression(scheme)),
    };
    let dfd_section = Section::read32(&mut header)?;
    let kvd_section = Section::read32(&mut header)?;
    let global_section = Section::read64(&mut header)?;
    if kvd_section.length > MAX_METADATA_BYTES as u64 {
        return Err(Error::Limit("metadata bytes"));
    }

    let mut next = HEADER_BYTES + count as usize * LEVEL_ENTRY_BYTES;
    let descriptor = dfd::read(
        dfd_section.bytes(bytes, &mut next, 4, "DFD range is invalid")?,
        vk,
        supercompression,
    )?;
    check_scheme(descriptor.payload, supercompression)?;
    if type_size != dfd::type_size(descriptor.payload) {
        return Err(Error::Container("typeSize does not match the texture format"));
    }
    if declared_levels == 0 && descriptor.payload.block_layout().0 > 1 {
        return Err(Error::Container(
            "block-compressed payloads must declare a level count",
        ));
    }
    let info = TextureInfo {
        width,
        height,
        shape,
        payload: descriptor.payload,
        color_space: descriptor.color_space,
        color_primaries: descriptor.color_primaries,
        premultiplied_alpha: descriptor.premultiplied_alpha,
        metadata: metadata::read(
            kvd_section.bytes(bytes, &mut next, 4, "key/value range is invalid")?,
            shape,
        )?,
    };
    check_level_totals(info, count)?;
    let global_data = global_section.bytes(bytes, &mut next, 8, "global data range is invalid")?;
    if global_data.is_empty() == (supercompression == Supercompression::BasisLz) {
        return Err(Error::Container(
            "global data must be present exactly for BasisLZ",
        ));
    }

    let alignment = level_alignment(info.payload, supercompression);
    let mut index_bytes = Reader::new(header.bytes, "level index is truncated");
    let mut entries = [(Section { offset: 0, length: 0 }, 0); MAX_LEVELS as usize];
    let entries = entries
        .get_mut(..count as usize)
        .ok_or(Error::Limit("level count"))?;
    for (section, unpacked) in entries.iter_mut() {
        *section = Section::read64(&mut index_bytes)?;
        *unpacked = index_bytes.u64()?;
    }
    let mut levels = Vec::with_capacity(count as usize);
    for (index, &(section, unpacked)) in entries.iter().enumerate().rev() {
        let index = index as u32;
        let fail = |reason| Error::Level { index, reason };
        let (width, height) = dimensions(width, height, index);
        let expected = level_bytes(info.payload.block_layout(), width, height, shape)? as u64;
        let correct_lengths = match supercompression {
            Supercompression::None => unpacked == expected && section.length == expected,
            Supercompression::Zstd => unpacked == expected,
            Supercompression::BasisLz => unpacked == 0,
        };
        if !correct_lengths || section.length == 0 {
            return Err(fail("invalid stored or uncompressed byte length"));
        }
        let data = section
            .bytes(bytes, &mut next, alignment, "level range or padding is invalid")
            .map_err(|_| fail("invalid offset, range or padding"))?;
        if supercompression == Supercompression::Zstd {
            prepare::check_zstd(data, unpacked, index)?;
        }
        levels.push(SourceLevel {
            width,
            height,
            stored_bytes: data,
            uncompressed_byte_length: unpacked as usize,
        });
    }
    if next != bytes.len() {
        return Err(Error::Container("unexpected trailing bytes"));
    }
    levels.reverse();
    let texture = Texture {
        info,
        supercompression,
        levels,
        global_data,
    };
    if let Payload::Etc1s(channels) = info.payload {
        basis::Global::parse(&texture)?.check_slices(&texture, channels)?;
    }
    Ok(texture)
}

/// Validate the complete asset, including all zstd and Basis levels.
pub fn validate(bytes: &[u8]) -> Result<()> {
    prepare::validate_levels(&read(bytes)?)
}
