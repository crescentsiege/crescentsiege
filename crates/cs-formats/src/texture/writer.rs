use std::io::{self, Write};

use super::ktx2::{
    HEADER_BYTES, IDENTIFIER, LEVEL_ENTRY_BYTES, check_level_totals, check_scheme, check_shape, dimensions,
    level_alignment,
};
use super::{
    Error, MAX_ASSET_BYTES, Result, Supercompression, TextureInfo, asset_size, dfd, level_bytes, metadata,
    validate,
};

/// Input to the KTX2 container writer. Payload encoding is supplied by the caller.
#[derive(Clone, Copy, Debug)]
pub struct WriteTexture<'a> {
    pub info: TextureInfo<'a>,
    pub supercompression: Supercompression,
    /// Levels in base-first order. Native and UASTC input is before zstd compression.
    /// For ETC1S, provide the BasisLZ slice bytes exactly as they will be stored.
    pub levels: &'a [&'a [u8]],
    /// BasisLZ global data, complete with image descriptors, or an empty slice.
    pub global_data: &'a [u8],
}

/// Write a deterministic KTX2 asset and validate the resulting payload.
pub fn write(input: &WriteTexture<'_>) -> Result<Vec<u8>> {
    let info = input.info;
    let scheme = input.supercompression;
    let count = u32::try_from(input.levels.len()).map_err(|_| Error::Limit("level count"))?;
    check_shape(info.width, info.height, info.shape, count)?;
    check_scheme(info.payload, scheme)?;
    check_level_totals(info, count)?;
    if input.global_data.is_empty() == (scheme == Supercompression::BasisLz) {
        return Err(Error::Container(
            "global data must be present exactly for BasisLZ",
        ));
    }

    let mut input_bytes = asset_size(input.global_data.len() as u64)? as u64;
    for (index, data) in input.levels.iter().enumerate() {
        input_bytes += asset_size(data.len() as u64)? as u64;
        let index = index as u32;
        let (width, height) = dimensions(info.width, info.height, index);
        let expected = level_bytes(info.payload.block_layout(), width, height, info.shape)?;
        if data.is_empty() || (scheme != Supercompression::BasisLz && data.len() != expected) {
            return Err(Error::Level {
                index,
                reason: "incorrect input byte length",
            });
        }
    }
    asset_size(input_bytes)?;

    let dfd = dfd::write(info);
    let kvd = metadata::write(info.metadata, info.shape)?;
    let dfd_offset = HEADER_BYTES + (count as usize) * LEVEL_ENTRY_BYTES;
    let kvd_offset = dfd_offset + dfd.len();
    let metadata_end = kvd_offset + kvd.len();
    let global_offset = metadata_end.next_multiple_of(8);
    let alignment = level_alignment(info.payload, scheme);
    let mut capacity = metadata_end;
    if scheme != Supercompression::Zstd {
        if !input.global_data.is_empty() {
            capacity = global_offset + input.global_data.len();
        }
        for level in input.levels.iter().rev() {
            capacity = capacity.next_multiple_of(alignment) + level.len();
        }
        asset_size(capacity as u64)?;
    }
    let mut file = Vec::new();
    file.try_reserve_exact(capacity)?;
    file.extend_from_slice(&IDENTIFIER);
    for field in [
        dfd::vk_format(info.payload, info.color_space),
        dfd::type_size(info.payload),
        info.width,
        info.height,
        0,
        info.shape.array_layers(),
        info.shape.faces(),
        count,
        match scheme {
            Supercompression::None => 0,
            Supercompression::BasisLz => 1,
            Supercompression::Zstd => 2,
        },
        dfd_offset as u32,
        dfd.len() as u32,
        if kvd.is_empty() { 0 } else { kvd_offset as u32 },
        kvd.len() as u32,
    ] {
        file.extend_from_slice(&field.to_le_bytes());
    }
    let global_field = if input.global_data.is_empty() {
        0
    } else {
        global_offset as u64
    };
    file.extend_from_slice(&global_field.to_le_bytes());
    file.extend_from_slice(&(input.global_data.len() as u64).to_le_bytes());
    file.resize(dfd_offset, 0);
    file.extend_from_slice(&dfd);
    file.extend_from_slice(&kvd);
    if !input.global_data.is_empty() {
        file.resize(global_offset, 0);
        append(&mut file, input.global_data)?;
    }

    for (index, &data) in input.levels.iter().enumerate().rev() {
        let start = file.len().next_multiple_of(alignment);
        let padding = [0; 16];
        let pad = padding
            .get(..start - file.len())
            .ok_or(Error::Container("invalid output alignment"))?;
        append(&mut file, pad)?;
        if scheme == Supercompression::Zstd {
            compress_level(&mut file, data, index as u32)?;
        } else {
            append(&mut file, data)?;
        }
        let stored_len = file.len() - start;
        let unpacked_len = if scheme == Supercompression::BasisLz {
            0
        } else {
            data.len()
        };
        let offset = HEADER_BYTES + index * LEVEL_ENTRY_BYTES;
        let fields = file
            .get_mut(offset..offset + LEVEL_ENTRY_BYTES)
            .ok_or(Error::Container("missing output level index"))?;
        for (field, number) in fields
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip([start, stored_len, unpacked_len])
        {
            field.copy_from_slice(&(number as u64).to_le_bytes());
        }
    }
    validate(&file)?;
    Ok(file)
}

fn append(file: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    let end = asset_size(file.len() as u64 + bytes.len() as u64)?;
    if end > file.capacity() {
        let capacity = end.max(file.capacity().saturating_mul(2)).min(MAX_ASSET_BYTES);
        file.try_reserve_exact(capacity - file.len())?;
    }
    file.extend_from_slice(bytes);
    Ok(())
}

struct BoundedFile<'a>(&'a mut Vec<u8>);

impl Write for BoundedFile<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        append(self.0, bytes).map_err(io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn compress_level(file: &mut Vec<u8>, data: &[u8], index: u32) -> Result<()> {
    let err = |source| Error::Zstd { index, source };
    let mut encoder = zstd::stream::write::Encoder::new(BoundedFile(file), 3).map_err(err)?;
    encoder
        .set_pledged_src_size(Some(data.len() as u64))
        .map_err(err)?;
    encoder.include_checksum(true).map_err(err)?;
    encoder.write_all(data).map_err(err)?;
    encoder.finish().map_err(err)?;
    Ok(())
}
