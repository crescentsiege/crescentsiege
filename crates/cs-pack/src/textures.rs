use std::{borrow::Cow, collections::BTreeMap};

use cs_formats::texture::{
    self, ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
    WriteTexture,
};
use cs_pack_core::{AssetId, folder::TextureSource};
use globset::{GlobBuilder, GlobMatcher};
use image::{Rgba, RgbaImage};
use intel_tex_2::{RgbaSurface, bc7};
use serde::{Deserialize, Serialize};
use texpresso::{Algorithm, Format as Bc, Params};

use crate::files::{Context, Result};

mod basis;
mod basis_ffi;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Encoding {
    #[default]
    BasisEtc1s,
    BasisUastc,
    Bc7,
    Bc1,
    Bc3,
    Bc4,
    Bc5,
    Rgba8,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Transfer {
    #[default]
    Srgb,
    Linear,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    encode: Encoding,
    mips: bool,
    color_space: Transfer,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            encode: Encoding::default(),
            mips: true,
            color_space: Transfer::default(),
        }
    }
}

#[cfg(feature = "dev")]
impl Settings {
    /// The developer preview of a texture source with these settings, for hot reload (ENG-087): `rgba8` with mips,
    /// in the same colour space, so it encodes in a fraction of the time the package's own encoding takes.
    pub(crate) fn preview(self) -> Self {
        Self {
            encode: Encoding::Rgba8,
            mips: true,
            ..self
        }
    }
}

pub(crate) type RuleTable = BTreeMap<String, toml::Spanned<Settings>>;

pub(crate) struct Rules(Vec<(GlobMatcher, Settings)>);

impl Rules {
    pub(crate) fn new(entries: RuleTable) -> Result<Self> {
        let mut entries: Vec<_> = entries.into_iter().collect();
        entries.sort_by_key(|(_, settings)| settings.span().start);
        let mut rules = Vec::with_capacity(entries.len());
        for (pattern, settings) in entries {
            let glob = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build()
                .context(format_args!("[textures] glob {pattern:?}"))?;
            rules.push((glob.compile_matcher(), settings.into_inner()));
        }
        Ok(Self(rules))
    }

    pub(crate) fn for_source(&self, source: &AssetId) -> Settings {
        self.0
            .iter()
            .rev()
            .find(|(glob, _)| glob.is_match(source.as_str()))
            .map_or_else(Settings::default, |(_, settings)| *settings)
    }
}

#[derive(Serialize)]
struct Provenance<'a> {
    tool: &'static str,
    source: &'a AssetId,
    #[serde(flatten)]
    settings: Settings,
}

pub(crate) fn encode(
    bytes: &[u8],
    source: &AssetId,
    format: TextureSource,
    settings: Settings,
) -> Result<Vec<u8>> {
    let image = match format {
        TextureSource::Png => crate::read_png(bytes)?,
        TextureSource::Tga => crate::read_tga(bytes)?,
    };
    let provenance = serde_json::to_string(&Provenance {
        tool: "cs-pack",
        source,
        settings,
    })?;
    let color_space = match settings.color_space {
        Transfer::Srgb => ColorSpace::Srgb,
        Transfer::Linear => ColorSpace::Linear,
    };
    let info = TextureInfo {
        width: image.width(),
        height: image.height(),
        shape: TextureShape::D2,
        payload: Payload::Native(PixelFormat::Rgba8),
        color_space,
        color_primaries: u8::from(color_space == ColorSpace::Srgb),
        premultiplied_alpha: false,
        metadata: Metadata {
            orientation: Some("rd"),
            source: Some(&provenance),
            ..Metadata::default()
        },
    };
    let mipmaps = mipmaps(&image, settings.mips, color_space);
    match settings.encode {
        Encoding::BasisEtc1s => basis::write(info, &image, &mipmaps, basis::Mode::Etc1s),
        Encoding::BasisUastc => basis::write(info, &image, &mipmaps, basis::Mode::Uastc),
        encoding => write_native(info, &image, &mipmaps, encoding),
    }
}

fn write_native(
    info: TextureInfo<'_>,
    image: &RgbaImage,
    mipmaps: &[RgbaImage],
    encoding: Encoding,
) -> Result<Vec<u8>> {
    let (format, bc) = match encoding {
        Encoding::Bc1 if image.pixels().any(|Rgba([_, _, _, alpha])| *alpha < 128) => {
            (PixelFormat::Bc1Rgba, Some(Bc::Bc1))
        }
        Encoding::Bc1 => (PixelFormat::Bc1Rgb, Some(Bc::Bc1)),
        Encoding::Bc3 => (PixelFormat::Bc3, Some(Bc::Bc3)),
        Encoding::Bc4 => (PixelFormat::Bc4Unorm, Some(Bc::Bc4)),
        Encoding::Bc5 => (PixelFormat::Bc5Unorm, Some(Bc::Bc5)),
        Encoding::Bc7 => (PixelFormat::Bc7, None),
        Encoding::Rgba8 => (PixelFormat::Rgba8, None),
        Encoding::BasisEtc1s | Encoding::BasisUastc => {
            return Err("expected a native texture encoding".into());
        }
    };
    let levels: Vec<_> = std::iter::once(image)
        .chain(mipmaps)
        .map(|image| match bc {
            Some(bc) => encode_bc(bc, image).map(Cow::Owned),
            None if format == PixelFormat::Bc7 => encode_bc7(image).map(Cow::Owned),
            None => Ok(Cow::Borrowed(image.as_raw().as_slice())),
        })
        .collect::<Result<_>>()?;
    let levels: Vec<_> = levels.iter().map(Cow::as_ref).collect();
    Ok(texture::write(&WriteTexture {
        info: TextureInfo {
            payload: Payload::Native(format),
            ..info
        },
        supercompression: Supercompression::None,
        levels: &levels,
        global_data: &[],
    })?)
}

fn encode_bc(format: Bc, image: &RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let size = format.compressed_size(width, height);
    let mut blocks = Vec::new();
    blocks.try_reserve_exact(size)?;
    blocks.resize(size, 0);
    format.compress(
        image.as_raw(),
        width,
        height,
        Params {
            algorithm: Algorithm::IterativeClusterFit,
            weights: texpresso::COLOUR_WEIGHTS_UNIFORM,
            ..Params::default()
        },
        &mut blocks,
    );
    Ok(blocks)
}

fn encode_bc7(image: &RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = image.dimensions();
    let (padded_width, padded_height) = (width.next_multiple_of(4), height.next_multiple_of(4));
    // ISPC expects a full 4×4 tile at every offset. Repeat edge texels into partial tiles.
    let data = if (width, height) == (padded_width, padded_height) {
        Cow::Borrowed(image.as_raw().as_slice())
    } else {
        let mut padded = Vec::new();
        padded.try_reserve_exact((padded_width * padded_height * 4) as usize)?;
        for y in 0..padded_height {
            for x in 0..padded_width {
                padded.extend(image.get_pixel(x.min(width - 1), y.min(height - 1)).0);
            }
        }
        Cow::Owned(padded)
    };
    Ok(bc7::compress_blocks(
        &bc7::alpha_slow_settings(),
        &RgbaSurface {
            data: &data,
            width: padded_width,
            height: padded_height,
            stride: 4 * padded_width,
        },
    ))
}

fn mipmaps(image: &RgbaImage, enabled: bool, color_space: ColorSpace) -> Vec<RgbaImage> {
    let mut levels = Vec::new();
    if !enabled || image.dimensions() == (1, 1) {
        return levels;
    }
    let srgb = color_space == ColorSpace::Srgb;
    let to_linear: [f64; 256] = std::array::from_fn(|byte| {
        let value = byte as f64 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    loop {
        let previous = levels.last().unwrap_or(image);
        if previous.dimensions() == (1, 1) {
            break;
        }
        levels.push(box_mip(previous, srgb.then_some(&to_linear)));
    }
    levels
}

fn box_mip(image: &RgbaImage, to_linear: Option<&[f64; 256]>) -> RgbaImage {
    let (src_width, src_height) = image.dimensions();
    let (width, height) = ((src_width / 2).max(1), (src_height / 2).max(1));
    let area = f64::from(src_width * src_height);
    RgbaImage::from_fn(width, height, |x, y| {
        // Measure coverage in integer units of 1/width and 1/height of a source texel.
        // Fractional coverage keeps the box filter centered when a side is odd.
        let (left, right) = (x * src_width, (x + 1) * src_width);
        let (top, bottom) = (y * src_height, (y + 1) * src_height);
        let mut sum = [0.0; 4];
        for sy in top / height..bottom.div_ceil(height) {
            let overlap_y = bottom.min((sy + 1) * height) - top.max(sy * height);
            for sx in left / width..right.div_ceil(width) {
                let overlap_x = right.min((sx + 1) * width) - left.max(sx * width);
                let weight = f64::from(overlap_x * overlap_y);
                let [r, g, b, a] = image.get_pixel(sx, sy).0;
                let rgb = [r, g, b].map(|byte| {
                    to_linear
                        .and_then(|table| table.get(usize::from(byte)))
                        .map_or_else(|| f64::from(byte), |linear| linear * 255.0)
                });
                for (sum, linear) in sum.iter_mut().zip(rgb.into_iter().chain([f64::from(a)])) {
                    *sum += linear * weight;
                }
            }
        }
        let mut pixel = sum.map(|value| value / area);
        if to_linear.is_some() {
            let [r, g, b, _] = &mut pixel;
            for value in [r, g, b] {
                let linear = *value / 255.0;
                *value = 255.0
                    * if linear <= 0.0031308 {
                        12.92 * linear
                    } else {
                        1.055 * linear.powf(1.0 / 2.4) - 0.055
                    };
            }
        }
        Rgba(pixel.map(|value| value.round() as u8))
    })
}

#[cfg(test)]
mod tests {
    use cs_formats::texture::{DeviceCaps, Etc1sChannels, Quality, UastcChannels};
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    use super::*;

    #[test]
    fn t_arch_031_basis_encodes_are_identical_five_times_in_one_process() -> Result<()> {
        let id = "gradient.png".parse()?;
        let image = RgbaImage::from_fn(19, 13, |x, y| Rgba([12 * x as u8, 17 * y as u8, 64, 255]));
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(image.as_raw(), 19, 13, ExtendedColorType::Rgba8)?;

        for (encode, payload) in [
            (Encoding::BasisEtc1s, Payload::Etc1s(Etc1sChannels::Rgb)),
            (Encoding::BasisUastc, Payload::Uastc(UastcChannels::Rgb)),
        ] {
            let settings = Settings {
                encode,
                ..Settings::default()
            };
            let first = super::encode(&png, &id, TextureSource::Png, settings)?;
            for _ in 1..5 {
                assert_eq!(first, super::encode(&png, &id, TextureSource::Png, settings)?);
            }
            let texture = texture::read(&first)?;
            assert_eq!(texture.info().payload, payload);
            assert_eq!(
                texture::prepare(&texture, DeviceCaps::default(), Quality::High)?.len(),
                5
            );
        }
        Ok(())
    }

    /// An uncompressed 32-bit TGA with a top-left origin.
    fn tga(image: &RgbaImage) -> Vec<u8> {
        let mut bytes = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        for side in [image.width(), image.height()] {
            bytes.extend((side as u16).to_le_bytes());
        }
        bytes.extend([32, 0x28]);
        for Rgba([r, g, b, a]) in image.pixels() {
            bytes.extend([*b, *g, *r, *a]);
        }
        bytes
    }

    // TEX-030: native encodings store their block format and a full box-filtered mip chain; BC1 keeps alpha
    // only when a texel needs it, and `rgba8` stores the decoded source texels.
    #[test]
    fn tex_030_native_encodings_store_their_format_and_mip_chain() -> Result<()> {
        let id = "art/sample.tga".parse()?;
        let image = RgbaImage::from_fn(6, 5, |x, y| {
            Rgba([
                40 * x as u8,
                50 * y as u8,
                200,
                if (x, y) == (0, 0) { 0 } else { 255 },
            ])
        });
        let source = tga(&image);
        for (encode, format) in [
            (Encoding::Bc1, PixelFormat::Bc1Rgba),
            (Encoding::Bc3, PixelFormat::Bc3),
            (Encoding::Bc4, PixelFormat::Bc4Unorm),
            (Encoding::Bc5, PixelFormat::Bc5Unorm),
            (Encoding::Bc7, PixelFormat::Bc7),
            (Encoding::Rgba8, PixelFormat::Rgba8),
        ] {
            let settings = Settings {
                encode,
                mips: true,
                color_space: Transfer::Linear,
            };
            let bytes = super::encode(&source, &id, TextureSource::Tga, settings)?;
            let texture = texture::read(&bytes)?;
            let info = texture.info();
            assert_eq!(info.payload, Payload::Native(format));
            assert_eq!((info.color_space, info.color_primaries), (ColorSpace::Linear, 0));
            let (block_width, block_height, block_bytes) = format.block_layout();
            let levels: Vec<_> = texture
                .levels()
                .iter()
                .map(|level| (level.width, level.height, level.stored_bytes.len()))
                .collect();
            let expected: Vec<_> = [(6, 5), (3, 2), (1, 1)]
                .into_iter()
                .map(|(width, height)| {
                    let blocks = u32::div_ceil(width, block_width) * u32::div_ceil(height, block_height);
                    (width, height, (blocks * block_bytes) as usize)
                })
                .collect();
            assert_eq!(levels, expected, "{encode:?}");
        }
        let rgba8 = Settings {
            encode: Encoding::Rgba8,
            mips: false,
            color_space: Transfer::Srgb,
        };
        let bytes = super::encode(&source, &id, TextureSource::Tga, rgba8)?;
        let texture = texture::read(&bytes)?;
        assert_eq!(texture.info().color_space, ColorSpace::Srgb);
        assert_eq!(texture.levels().len(), 1);
        assert_eq!(texture.levels()[0].stored_bytes, image.as_raw().as_slice());

        let opaque = RgbaImage::from_fn(4, 4, |x, _| Rgba([60 * x as u8, 9, 9, 200]));
        let bc1 = Settings {
            encode: Encoding::Bc1,
            ..Settings::default()
        };
        let bytes = super::encode(&tga(&opaque), &id, TextureSource::Tga, bc1)?;
        assert_eq!(
            texture::read(&bytes)?.info().payload,
            Payload::Native(PixelFormat::Bc1Rgb)
        );
        // A truncated TGA is refused before decoding.
        let error = super::encode(&source[..20], &id, TextureSource::Tga, rgba8)
            .unwrap_err()
            .to_string();
        assert_eq!(error, "truncated TGA pixels");
        Ok(())
    }

    // TEX-030, TEX-004: sRGB mips average in linear light, linear mips average the stored values.
    #[test]
    fn tex_030_tex_004_mips_average_srgb_in_linear_light() {
        let pair = RgbaImage::from_fn(2, 1, |x, _| Rgba([255 * x as u8; 4]));
        let linear = mipmaps(&pair, true, ColorSpace::Linear);
        assert_eq!(linear.len(), 1);
        assert_eq!(linear[0].get_pixel(0, 0).0, [128; 4]);
        let srgb = mipmaps(&pair, true, ColorSpace::Srgb);
        assert_eq!(srgb[0].get_pixel(0, 0).0, [188, 188, 188, 128]);
        assert!(mipmaps(&pair, false, ColorSpace::Srgb).is_empty());
    }

    // TEX-030: [textures] rules match source paths and the last declared matching rule wins.
    #[test]
    fn tex_030_rules_pick_the_last_declared_match() {
        let table: RuleTable = toml::from_str(
            "\"zz/**\" = { encode = \"bc4\" }\n\"**\" = { encode = \"bc7\" }\n\"ui/*.png\" = { encode = \"rgba8\", mips = false }\n",
        )
        .unwrap();
        let rules = Rules::new(table).unwrap();
        let settings = |path: &str| {
            let settings = rules.for_source(&path.parse().unwrap());
            (format!("{:?}", settings.encode), settings.mips)
        };
        assert_eq!(settings("ui/a.png"), ("Rgba8".to_owned(), false));
        assert_eq!(settings("ui/deep/a.png"), ("Bc7".to_owned(), true));
        // Declaration order decides, not key order: `**` comes after `zz/**`.
        assert_eq!(settings("zz/a.png"), ("Bc7".to_owned(), true));
        let invalid: RuleTable = toml::from_str("\"ui/[\" = {}\n").unwrap();
        let error = Rules::new(invalid).err().unwrap().to_string();
        assert!(error.contains("[textures] glob \"ui/[\""), "{error}");
    }
}
