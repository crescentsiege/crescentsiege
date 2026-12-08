use basisu::basislz::etc1s::Etc1sTranscoder;

use super::ktx2::{Reader, take};
use super::{Error, Etc1sChannels, PixelFormat, Result, Texture, etc1s};

const IMAGE_DESC_BYTES: usize = 20;

pub(super) struct Global<'a> {
    images: &'a [u8],
    endpoints: &'a [u8],
    selectors: &'a [u8],
    tables: &'a [u8],
    endpoint_count: u32,
    selector_count: u32,
}

impl<'a> Global<'a> {
    pub fn parse(texture: &Texture<'a>) -> Result<Self> {
        let context = "invalid BasisLZ global data";
        let mut data = Reader::new(texture.global_data, context);
        let endpoint_count = data.u16()?.into();
        let selector_count = data.u16()?.into();
        let endpoint_bytes = data.u32()? as usize;
        let selector_bytes = data.u32()? as usize;
        let table_bytes = data.u32()? as usize;
        if data.u32()? != 0
            || endpoint_count == 0
            || selector_count == 0
            || endpoint_bytes == 0
            || selector_bytes == 0
            || table_bytes == 0
        {
            return Err(Error::Container(context));
        }
        let image_count =
            texture.levels.len() * texture.info.shape.layers() as usize * texture.info.shape.faces() as usize;
        let images = take(&mut data.bytes, IMAGE_DESC_BYTES * image_count, context)?;
        let endpoints = take(&mut data.bytes, endpoint_bytes, context)?;
        let selectors = take(&mut data.bytes, selector_bytes, context)?;
        let tables = take(&mut data.bytes, table_bytes, context)?;
        if !data.bytes.is_empty() {
            return Err(Error::Container(context));
        }
        Ok(Self {
            images,
            endpoints,
            selectors,
            tables,
            endpoint_count,
            selector_count,
        })
    }

    pub fn decoder(&self) -> Result<Etc1sTranscoder> {
        let mut decoder = Etc1sTranscoder::new();
        if !decoder.decode_palettes(
            self.endpoint_count,
            self.endpoints,
            self.selector_count,
            self.selectors,
        ) || !decoder.decode_tables(self.tables)
        {
            return Err(Error::Container("invalid BasisLZ codebooks or Huffman tables"));
        }
        Ok(decoder)
    }

    pub fn check_slices(&self, texture: &Texture<'_>, channels: Etc1sChannels) -> Result<()> {
        let shape = texture.info.shape;
        let image_count = (shape.layers() * shape.faces()) as usize;
        for (index, (level, descs)) in texture
            .levels
            .iter()
            .zip(self.images.chunks_exact(IMAGE_DESC_BYTES * image_count))
            .enumerate()
        {
            for desc in descs.as_chunks::<IMAGE_DESC_BYTES>().0 {
                ImageSlices::read(desc, level.stored_bytes, channels, index as u32)?;
            }
        }
        Ok(())
    }

    pub fn transcode_level(
        &self,
        texture: &Texture<'_>,
        index: u32,
        decoder: &Etc1sTranscoder,
        channels: Etc1sChannels,
        target: PixelFormat,
        out: &mut [u8],
    ) -> Result<()> {
        let fail = |reason| Error::Level { index, reason };
        let level = texture
            .levels
            .get(index as usize)
            .ok_or_else(|| fail("missing BasisLZ level"))?;
        let bx = level.width.div_ceil(4);
        let by = level.height.div_ceil(4);
        let images = (texture.info.shape.layers() * texture.info.shape.faces()) as usize;
        let desc_size = IMAGE_DESC_BYTES * images;
        let offset = index as usize * desc_size;
        let descs = self
            .images
            .get(offset..offset + desc_size)
            .ok_or_else(|| fail("missing BasisLZ image descriptors"))?;
        let image_bytes = (bx * by * target.block_layout().2) as usize;
        for (desc, out) in descs
            .as_chunks::<IMAGE_DESC_BYTES>()
            .0
            .iter()
            .zip(out.chunks_exact_mut(image_bytes))
        {
            let image = ImageSlices::read(desc, level.stored_bytes, channels, index)?;
            etc1s::transcode(decoder, image.color, image.second, (bx, by), out)
                .ok_or_else(|| fail("invalid ETC1S bitstream"))?;
        }
        Ok(())
    }
}

struct ImageSlices<'a> {
    color: &'a [u8],
    second: Option<&'a [u8]>,
}

impl<'a> ImageSlices<'a> {
    fn read(desc: &[u8], level: &'a [u8], channels: Etc1sChannels, index: u32) -> Result<Self> {
        let mut desc = Reader::new(desc, "BasisLZ image descriptor");
        let fail = |reason| Error::Level { index, reason };
        if desc.u32()? != 0 {
            return Err(fail(
                "unsupported BasisLZ image flags; use a texture sequence for animation",
            ));
        }
        let color_offset = desc.u32()? as usize;
        let color_len = desc.u32()? as usize;
        let second_offset = desc.u32()? as usize;
        let second_len = desc.u32()? as usize;
        let slice = |offset: usize, len: usize| {
            offset
                .checked_add(len)
                .filter(|_| len != 0)
                .and_then(|end| level.get(offset..end))
                .ok_or_else(|| fail("BasisLZ image slice exceeds its level or is empty"))
        };
        let color = slice(color_offset, color_len)?;
        let second = if channels.has_second_slice() {
            Some(slice(second_offset, second_len)?)
        } else if second_offset == 0 && second_len == 0 {
            None
        } else {
            return Err(fail("unexpected second ETC1S slice"));
        };
        Ok(Self { color, second })
    }
}

pub(super) fn uastc_block(block: &[u8; 16], index: u32) -> Result<[u8; 16]> {
    basisu::uastc::bc7::transcode_uastc_to_bc7(block).ok_or(Error::Level {
        index,
        reason: "invalid UASTC block",
    })
}
