//! Synthetic texture assets covering every TEX-002 payload, with and without mips,
//! cube map, 2D array, non-power-of-two 7×5 BC textures, and `.cstexseq` sequences.

mod basis;

use cs_formats::texture::{
    self, AlphaHint, ColorSpace, Etc1sChannels, Metadata, Packed16, Payload, PixelFormat, Supercompression,
    TextureInfo, TextureShape, UastcChannels, WriteTexture,
};

use crate::error::Error;

/// Generated asset entry: relative asset path (PKG-010) and exact bytes.
pub(crate) struct GeneratedFile {
    pub(crate) id: String,
    pub(crate) bytes: Vec<u8>,
}

const SOURCE_TAG: &str = "cs-testdata";

/// Generates all synthetic texture assets (KTX2 files and `.cstexseq` sequences).
pub(crate) fn generate_all() -> Result<Vec<GeneratedFile>, Error> {
    let mut files = Vec::with_capacity(31);

    // Every TEX-002 native payload, mixing with/without mips, sRGB/linear, raw/zstd, and metadata.
    files.push(make_native(
        "textures/bc1_rgb_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc1Rgb,
        ColorSpace::Srgb,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            lowq_skip: Some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([180, 110, 72, 255]),
            orientation: Some("rd"),
            swizzle: None,
        },
        0,
    )?);
    files.push(make_native(
        "textures/bc1_rgba_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc1Rgba,
        ColorSpace::Srgb,
        1,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Mask),
            lowq_skip: None,
            source: Some(SOURCE_TAG),
            average_rgba: Some([140, 190, 90, 128]),
            orientation: Some("rd"),
            swizzle: None,
        },
        1,
    )?);
    files.push(make_native(
        "textures/bc2_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc2,
        ColorSpace::Srgb,
        4,
        Supercompression::Zstd,
        Metadata {
            alpha: Some(AlphaHint::Blend),
            lowq_skip: Some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([96, 160, 210, 180]),
            orientation: Some("rd"),
            swizzle: None,
        },
        2,
    )?);
    files.push(make_native(
        "textures/bc3_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc3,
        ColorSpace::Srgb,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Blend),
            lowq_skip: Some(2),
            source: Some(SOURCE_TAG),
            average_rgba: Some([168, 124, 196, 200]),
            orientation: Some("rd"),
            swizzle: None,
        },
        3,
    )?);
    files.push(make_native(
        "textures/bc4_unorm_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc4Unorm,
        ColorSpace::Linear,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            lowq_skip: None,
            source: Some(SOURCE_TAG),
            average_rgba: Some([144, 0, 0, 255]),
            orientation: Some("rd"),
            swizzle: Some("rrr1"),
        },
        4,
    )?);
    files.push(make_native(
        "textures/bc4_snorm_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc4Snorm,
        ColorSpace::Linear,
        1,
        Supercompression::None,
        Metadata {
            source: Some(SOURCE_TAG),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        5,
    )?);
    files.push(make_native(
        "textures/bc5_unorm_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc5Unorm,
        ColorSpace::Linear,
        4,
        Supercompression::Zstd,
        Metadata {
            source: Some(SOURCE_TAG),
            average_rgba: Some([128, 128, 255, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        6,
    )?);
    files.push(make_native(
        "textures/bc5_snorm_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc5Snorm,
        ColorSpace::Linear,
        1,
        Supercompression::None,
        Metadata {
            source: Some(SOURCE_TAG),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        7,
    )?);
    files.push(make_native(
        "textures/bc7_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc7,
        ColorSpace::Srgb,
        4,
        Supercompression::Zstd,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            lowq_skip: Some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([210, 175, 95, 255]),
            orientation: Some("rd"),
            swizzle: None,
        },
        8,
    )?);
    files.push(make_native(
        "textures/bc7_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bc7,
        ColorSpace::Srgb,
        1,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Blend),
            source: Some(SOURCE_TAG),
            average_rgba: Some([110, 200, 170, 220]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        9,
    )?);

    // Basis Universal ETC1S (with mips + RGB, without mips + RGBA) and UASTC (with mips + zstd, without mips + raw).
    files.push(make_etc1s(
        "textures/etc1s_rgb_mips.ktx2",
        8,
        8,
        4,
        false,
        ColorSpace::Srgb,
    )?);
    files.push(make_etc1s(
        "textures/etc1s_rgba_nomips.ktx2",
        8,
        8,
        1,
        true,
        ColorSpace::Srgb,
    )?);
    files.push(make_uastc(
        "textures/uastc_rgb_mips.ktx2",
        8,
        8,
        4,
        false,
        Supercompression::Zstd,
        ColorSpace::Srgb,
    )?);
    files.push(make_uastc(
        "textures/uastc_rgba_nomips.ktx2",
        8,
        8,
        1,
        true,
        Supercompression::None,
        ColorSpace::Srgb,
    )?);

    // Uncompressed RGBA8, BGRA8, R8, and legacy 16-bit packed formats.
    files.push(make_native(
        "textures/rgba8_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Rgba8,
        ColorSpace::Srgb,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            lowq_skip: Some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([140, 160, 200, 255]),
            orientation: Some("rd"),
            swizzle: Some("rgba"),
        },
        10,
    )?);
    files.push(make_native(
        "textures/rgba8_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Rgba8,
        ColorSpace::Linear,
        1,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Blend),
            source: Some(SOURCE_TAG),
            average_rgba: Some([200, 120, 160, 192]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        11,
    )?);
    files.push(make_native(
        "textures/bgra8_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Bgra8,
        ColorSpace::Srgb,
        4,
        Supercompression::Zstd,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some([110, 175, 195, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        12,
    )?);
    files.push(make_native(
        "textures/r5g6b5_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Packed16(Packed16::R5G6B5),
        ColorSpace::Linear,
        1,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some([180, 140, 90, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        13,
    )?);
    files.push(make_native(
        "textures/a1r5g5b5_nomips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Packed16(Packed16::A1R5G5B5),
        ColorSpace::Linear,
        1,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Mask),
            source: Some(SOURCE_TAG),
            average_rgba: Some([120, 180, 150, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        14,
    )?);
    files.push(make_native(
        "textures/a4r4g4b4_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::Packed16(Packed16::A4R4G4B4),
        ColorSpace::Linear,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Blend),
            source: Some(SOURCE_TAG),
            average_rgba: Some([160, 130, 190, 170]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        15,
    )?);
    files.push(make_native(
        "textures/r8_mips.ktx2",
        8,
        8,
        TextureShape::D2,
        PixelFormat::R8,
        ColorSpace::Linear,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some([150, 0, 0, 255]),
            orientation: Some("rd"),
            swizzle: Some("rrr1"),
            ..Metadata::default()
        },
        16,
    )?);

    // Cube map (6 distinct faces, 4 mips) and 2D array (3 distinct layers, 4 mips).
    files.push(make_native(
        "textures/cube_rgba8.ktx2",
        8,
        8,
        TextureShape::Cube,
        PixelFormat::Rgba8,
        ColorSpace::Srgb,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some([128, 128, 128, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        17,
    )?);
    files.push(make_native(
        "textures/array_rgba8.ktx2",
        8,
        8,
        TextureShape::D2Array { layers: 3 },
        PixelFormat::Rgba8,
        ColorSpace::Srgb,
        4,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some([140, 140, 140, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        18,
    )?);

    // 7×5 non-power-of-two, non-square BC textures (padded to 8×8 on GPU, TEX-013).
    files.push(make_native(
        "textures/npot_7x5_bc3.ktx2",
        7,
        5,
        TextureShape::D2,
        PixelFormat::Bc3,
        ColorSpace::Srgb,
        3,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Blend),
            lowq_skip: Some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([185, 130, 95, 220]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        19,
    )?);
    files.push(make_native(
        "textures/npot_7x5_bc1_nomips.ktx2",
        7,
        5,
        TextureShape::D2,
        PixelFormat::Bc1Rgb,
        ColorSpace::Srgb,
        1,
        Supercompression::None,
        Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some([95, 170, 200, 255]),
            orientation: Some("rd"),
            ..Metadata::default()
        },
        20,
    )?);

    // Three distinct frames for `.cstexseq` and material `texture_frames`.
    for (index, tint) in [
        (0u32, [224u8, 72, 64, 255]),
        (1u32, [64u8, 212, 88, 255]),
        (2u32, [72u8, 120, 232, 255]),
    ] {
        let id = format!("textures/seq_frame_{index}.ktx2");
        files.push(make_solid_checker_rgba8(&id, 8, 8, tint)?);
    }

    // Three-frame texture sequences covering all three TEX-020 loop modes.
    for (name, mode) in [
        ("textures/anim_loop.cstexseq", "loop"),
        ("textures/anim_once.cstexseq", "once"),
        ("textures/anim_pingpong.cstexseq", "ping-pong"),
    ] {
        let text = format!(
            "frames = [\n  \"textures/seq_frame_0.ktx2\",\n  \"textures/seq_frame_1.ktx2\",\n  \
             \"textures/seq_frame_2.ktx2\",\n]\nframe_rate = 2.0\nloop_mode = \"{mode}\"\n"
        );
        let bytes = text.into_bytes();
        texture::sequence::validate(&bytes).map_err(|source| Error::TextureSequence {
            asset_id: name.to_owned(),
            source,
        })?;
        files.push(GeneratedFile {
            id: name.to_owned(),
            bytes,
        });
    }

    Ok(files)
}

#[allow(clippy::too_many_arguments)]
fn make_native(
    id: &str,
    width: u32,
    height: u32,
    shape: TextureShape,
    format: PixelFormat,
    color_space: ColorSpace,
    mip_count: u32,
    supercompression: Supercompression,
    metadata: Metadata<'_>,
    seed: u32,
) -> Result<GeneratedFile, Error> {
    let levels: Vec<Vec<u8>> = (0..mip_count)
        .map(|level| {
            let lw = (width >> level).max(1);
            let lh = (height >> level).max(1);
            build_native_level(lw, lh, shape, format, level, seed)
        })
        .collect();
    let slices: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
    let info = TextureInfo {
        width,
        height,
        shape,
        payload: Payload::Native(format),
        color_space,
        color_primaries: u8::from(color_space == ColorSpace::Srgb),
        premultiplied_alpha: false,
        metadata,
    };
    let bytes = texture::write(&WriteTexture {
        info,
        supercompression,
        levels: &slices,
        global_data: &[],
    })
    .map_err(|source| Error::Texture {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(GeneratedFile {
        id: id.to_owned(),
        bytes,
    })
}

fn make_etc1s(
    id: &str,
    width: u32,
    height: u32,
    mip_count: u32,
    with_alpha: bool,
    color_space: ColorSpace,
) -> Result<GeneratedFile, Error> {
    let encoded = basis::encode_etc1s(width, height, mip_count, with_alpha);
    let slices: Vec<&[u8]> = encoded.levels.iter().map(Vec::as_slice).collect();
    let channels = if with_alpha {
        Etc1sChannels::Rgba
    } else {
        Etc1sChannels::Rgb
    };
    let info = TextureInfo {
        width,
        height,
        shape: TextureShape::D2,
        payload: Payload::Etc1s(channels),
        color_space,
        color_primaries: u8::from(color_space == ColorSpace::Srgb),
        premultiplied_alpha: false,
        metadata: Metadata {
            alpha: Some(if with_alpha {
                AlphaHint::Blend
            } else {
                AlphaHint::Opaque
            }),
            lowq_skip: (mip_count > 1).then_some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([148, 132, 128, if with_alpha { 196 } else { 255 }]),
            orientation: Some("rd"),
            swizzle: None,
        },
    };
    let bytes = texture::write(&WriteTexture {
        info,
        supercompression: Supercompression::BasisLz,
        levels: &slices,
        global_data: &encoded.global_data,
    })
    .map_err(|source| Error::Texture {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(GeneratedFile {
        id: id.to_owned(),
        bytes,
    })
}

fn make_uastc(
    id: &str,
    width: u32,
    height: u32,
    mip_count: u32,
    with_alpha: bool,
    supercompression: Supercompression,
    color_space: ColorSpace,
) -> Result<GeneratedFile, Error> {
    let levels: Vec<Vec<u8>> = (0..mip_count)
        .map(|level| {
            let lw = (width >> level).max(1);
            let lh = (height >> level).max(1);
            basis::uastc_level(lw, lh, with_alpha, level)
        })
        .collect();
    let slices: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
    let channels = if with_alpha {
        UastcChannels::Rgba
    } else {
        UastcChannels::Rgb
    };
    let info = TextureInfo {
        width,
        height,
        shape: TextureShape::D2,
        payload: Payload::Uastc(channels),
        color_space,
        color_primaries: u8::from(color_space == ColorSpace::Srgb),
        premultiplied_alpha: false,
        metadata: Metadata {
            alpha: Some(if with_alpha {
                AlphaHint::Blend
            } else {
                AlphaHint::Opaque
            }),
            lowq_skip: (mip_count > 1).then_some(1),
            source: Some(SOURCE_TAG),
            average_rgba: Some([120, 160, 190, if with_alpha { 160 } else { 255 }]),
            orientation: Some("rd"),
            swizzle: None,
        },
    };
    let bytes = texture::write(&WriteTexture {
        info,
        supercompression,
        levels: &slices,
        global_data: &[],
    })
    .map_err(|source| Error::Texture {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(GeneratedFile {
        id: id.to_owned(),
        bytes,
    })
}

fn make_solid_checker_rgba8(
    id: &str,
    width: u32,
    height: u32,
    tint: [u8; 4],
) -> Result<GeneratedFile, Error> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let dark = ((x / 2) + (y / 2)) % 2 == 1;
            let [r, g, b, a] = tint;
            if dark {
                pixels.extend_from_slice(&[r / 2, g / 2, b / 2, a]);
            } else {
                pixels.extend_from_slice(&[r, g, b, a]);
            }
        }
    }
    let info = TextureInfo {
        width,
        height,
        shape: TextureShape::D2,
        payload: Payload::Native(PixelFormat::Rgba8),
        color_space: ColorSpace::Srgb,
        color_primaries: 1,
        premultiplied_alpha: false,
        metadata: Metadata {
            alpha: Some(AlphaHint::Opaque),
            source: Some(SOURCE_TAG),
            average_rgba: Some(tint),
            orientation: Some("rd"),
            ..Metadata::default()
        },
    };
    let levels = [pixels.as_slice()];
    let bytes = texture::write(&WriteTexture {
        info,
        supercompression: Supercompression::None,
        levels: &levels,
        global_data: &[],
    })
    .map_err(|source| Error::Texture {
        asset_id: id.to_owned(),
        source,
    })?;
    Ok(GeneratedFile {
        id: id.to_owned(),
        bytes,
    })
}

fn build_native_level(
    width: u32,
    height: u32,
    shape: TextureShape,
    format: PixelFormat,
    level: u32,
    seed: u32,
) -> Vec<u8> {
    let layers = shape.layers();
    let faces = shape.faces();
    let (bw, bh, block_bytes) = format.block_layout();
    let per_image = (width.div_ceil(bw) * height.div_ceil(bh) * block_bytes) as usize;
    let mut out = Vec::with_capacity(per_image * (layers * faces) as usize);

    for layer in 0..layers {
        for face in 0..faces {
            let tag = seed * 31 + layer * 13 + face * 7 + level * 5;
            match format {
                PixelFormat::Rgba8 => fill_rgba8(&mut out, width, height, tag, false),
                PixelFormat::Bgra8 => fill_rgba8(&mut out, width, height, tag, true),
                PixelFormat::R8 => {
                    for y in 0..height {
                        for x in 0..width {
                            out.push(((x * 29 + y * 37 + tag * 11) % 256) as u8);
                        }
                    }
                }
                PixelFormat::Packed16(packed) => fill_packed16(&mut out, width, height, packed, tag),
                PixelFormat::Bc1Rgb => fill_bc1(&mut out, width, height, false, tag),
                PixelFormat::Bc1Rgba => fill_bc1(&mut out, width, height, true, tag),
                PixelFormat::Bc2 => fill_bc2(&mut out, width, height, tag),
                PixelFormat::Bc3 => fill_bc3(&mut out, width, height, tag),
                PixelFormat::Bc4Unorm => fill_bc4(&mut out, width, height, false, tag),
                PixelFormat::Bc4Snorm => fill_bc4(&mut out, width, height, true, tag),
                PixelFormat::Bc5Unorm => fill_bc5(&mut out, width, height, false, tag),
                PixelFormat::Bc5Snorm => fill_bc5(&mut out, width, height, true, tag),
                PixelFormat::Bc7 => fill_bc7(&mut out, width, height, tag),
            }
        }
    }
    out
}

fn fill_rgba8(out: &mut Vec<u8>, width: u32, height: u32, tag: u32, bgra: bool) {
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 28 + tag * 17 + 32) % 256) as u8;
            let g = ((y * 28 + tag * 23 + 48) % 256) as u8;
            let b = (((x + y) * 19 + tag * 41 + 64) % 256) as u8;
            let a = if (x + y) % 3 == 0 { 255 } else { 200 };
            if bgra {
                out.extend_from_slice(&[b, g, r, a]);
            } else {
                out.extend_from_slice(&[r, g, b, a]);
            }
        }
    }
}

fn fill_packed16(out: &mut Vec<u8>, width: u32, height: u32, packed: Packed16, tag: u32) {
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 3 + tag) & 0x1f) as u16;
            let g = ((y * 3 + tag) & 0x3f) as u16;
            let b = (((x + y) * 2 + tag) & 0x1f) as u16;
            let word = match packed {
                Packed16::R5G6B5 => (r << 11) | (g << 5) | b,
                Packed16::A1R5G5B5 => {
                    let a = u16::from((x + y) % 2 == 0);
                    (a << 15) | (r << 10) | ((g >> 1) << 5) | b
                }
                Packed16::A4R4G4B4 => {
                    let a = (((x + y) * 3 + 5) & 0x0f) as u16;
                    (a << 12) | ((r >> 1) << 8) | ((g >> 2) << 4) | (b >> 1)
                }
            };
            out.extend_from_slice(&word.to_le_bytes());
        }
    }
}

fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3)
}

fn bc1_block(c0: u16, c1: u16, indices: u32) -> [u8; 8] {
    let [a, b] = c0.to_le_bytes();
    let [c, d] = c1.to_le_bytes();
    let [e, f, g, h] = indices.to_le_bytes();
    [a, b, c, d, e, f, g, h]
}

fn fill_bc1(out: &mut Vec<u8>, width: u32, height: u32, alpha_mask: bool, tag: u32) {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    for y in 0..by {
        for x in 0..bx {
            let hi = rgb565(
                ((x * 64 + tag * 19 + 160) % 256) as u8,
                ((y * 64 + tag * 13 + 120) % 256) as u8,
                220,
            );
            let lo = rgb565(40, 64, ((x + y) * 48 + 48) as u8);
            let (c0, c1, indices) = if alpha_mask {
                // c0 <= c1 enables 1-bit alpha with index 3 = transparent.
                (lo.min(hi), lo.max(hi), 0x30_C0_30_C0)
            } else {
                // c0 > c1 selects 4-colour opaque interpolation.
                let a = hi.max(lo.saturating_add(1));
                let b = lo.min(a.saturating_sub(1));
                (a, b, 0x05_50_AF_FA)
            };
            out.extend_from_slice(&bc1_block(c0, c1, indices));
        }
    }
}

fn fill_bc2(out: &mut Vec<u8>, width: u32, height: u32, tag: u32) {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    for y in 0..by {
        for x in 0..bx {
            // 8 bytes explicit 4-bit alpha ramp across the 4 rows.
            let alpha_block: [u8; 8] = [0x48, 0xCF, 0x8C, 0xFF, 0x26, 0xAE, 0xFF, 0xFF];
            out.extend_from_slice(&alpha_block);
            let c0 = rgb565(220, ((x * 55 + tag * 11 + 80) % 256) as u8, 240);
            let c1 = rgb565(48, ((y * 55 + 40) % 256) as u8, 96);
            out.extend_from_slice(&bc1_block(c0.max(c1), c0.min(c1), 0x1B_E4_1B_E4));
        }
    }
}

fn bc4_block(v0: u8, v1: u8, selector_seed: u8) -> [u8; 8] {
    [
        v0,
        v1,
        selector_seed,
        selector_seed.wrapping_add(0x49),
        selector_seed.wrapping_add(0x92),
        selector_seed.wrapping_add(0x24),
        selector_seed.wrapping_add(0x6D),
        selector_seed.wrapping_add(0xB6),
    ]
}

fn fill_bc3(out: &mut Vec<u8>, width: u32, height: u32, tag: u32) {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    for y in 0..by {
        for x in 0..bx {
            out.extend_from_slice(&bc4_block(240, 80, ((x + y + tag) * 17) as u8));
            let c0 = rgb565(((x * 70 + tag * 21 + 140) % 256) as u8, 180, 224);
            let c1 = rgb565(64, ((y * 60 + 50) % 256) as u8, 80);
            out.extend_from_slice(&bc1_block(c0.max(c1), c0.min(c1), 0x55_AA_55_AA));
        }
    }
}

fn fill_bc4(out: &mut Vec<u8>, width: u32, height: u32, signed: bool, tag: u32) {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    for y in 0..by {
        for x in 0..bx {
            let (v0, v1) = if signed {
                (96i8 as u8, (-64i8) as u8)
            } else {
                (230u8, 40u8)
            };
            out.extend_from_slice(&bc4_block(v0, v1, ((x * 3 + y * 5 + tag) * 19) as u8));
        }
    }
}

fn fill_bc5(out: &mut Vec<u8>, width: u32, height: u32, signed: bool, tag: u32) {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    for y in 0..by {
        for x in 0..bx {
            let (r0, r1, g0, g1) = if signed {
                (64i8 as u8, (-64i8) as u8, 80i8 as u8, (-80i8) as u8)
            } else {
                (192u8, 64u8, 208u8, 48u8)
            };
            out.extend_from_slice(&bc4_block(r0, r1, ((x + tag) * 23) as u8));
            out.extend_from_slice(&bc4_block(g0, g1, ((y + tag) * 29) as u8));
        }
    }
}

/// Encodes a valid BC7 Mode 6 block (single subset, 7-bit RGBA endpoints + 1-bit p-bits + 4-bit indices).
fn bc7_mode6_block(c0: [u8; 4], c1: [u8; 4]) -> [u8; 16] {
    let mut bits = 0u128;
    let mut pos = 0u32;
    let mut put = |val: u128, count: u32| {
        let mask = (1u128 << count) - 1;
        bits |= (val & mask) << pos;
        pos += count;
    };
    // Mode 6 header: 6 zero bits then 1 bit (0b1000000 = 0x40, 7 bits).
    put(0x40, 7);
    // Endpoints: R0, R1, G0, G1, B0, B1, A0, A1 (7 bits each).
    for (a, b) in c0.into_iter().zip(c1) {
        put(u128::from(a >> 1), 7);
        put(u128::from(b >> 1), 7);
    }
    // P-bits for endpoints 0 and 1.
    put(u128::from(c0[0] & 1), 1);
    put(u128::from(c1[0] & 1), 1);
    // Texel 0 anchor index (3 bits, MSB implicitly 0).
    put(2, 3);
    // Remaining 15 texel indices (4 bits each): smooth ramp across the 4×4 block.
    for i in 1..16u128 {
        put(i, 4);
    }
    bits.to_le_bytes()
}

fn fill_bc7(out: &mut Vec<u8>, width: u32, height: u32, tag: u32) {
    let bx = width.div_ceil(4);
    let by = height.div_ceil(4);
    for y in 0..by {
        for x in 0..bx {
            let c0 = [
                ((x * 55 + tag * 17 + 160) % 256) as u8,
                ((y * 55 + tag * 13 + 120) % 256) as u8,
                210,
                255,
            ];
            let c1 = [48, 72, ((x + y) * 44 + 60) as u8, 220];
            out.extend_from_slice(&bc7_mode6_block(c0, c1));
        }
    }
}
