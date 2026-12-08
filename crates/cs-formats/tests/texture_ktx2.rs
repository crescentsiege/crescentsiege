#![allow(clippy::unwrap_used)] // Assertions in test fixture construction.

use std::borrow::Cow;

use cs_formats::texture::{
    AlphaHint, ColorSpace, DeviceCaps, Error, MAX_ASSET_BYTES, Metadata, Packed16, Payload, PixelFormat,
    Quality, Supercompression, Texture, TextureInfo, TextureShape, WriteTexture, expand_packed_pixel,
    first_mip, prepare, prepare_with_min_side, read, validate, write,
};

fn source_info(width: u32, height: u32, shape: TextureShape, payload: Payload) -> TextureInfo<'static> {
    TextureInfo {
        width,
        height,
        shape,
        payload,
        color_space: ColorSpace::Linear,
        color_primaries: 1,
        premultiplied_alpha: false,
        metadata: Metadata::default(),
    }
}

fn stored_size(width: u32, height: u32, shape: TextureShape, format: PixelFormat) -> usize {
    let (bw, bh, bytes) = format.block_layout();
    (width.div_ceil(bw) * height.div_ceil(bh) * bytes * shape.layers() * shape.faces()) as usize
}

fn native_bytes(
    info: TextureInfo<'_>,
    format: PixelFormat,
    count: u32,
    scheme: Supercompression,
) -> (Vec<u8>, Vec<Vec<u8>>) {
    let levels: Vec<Vec<u8>> = (0..count)
        .map(|level| {
            let size = stored_size(
                (info.width >> level).max(1),
                (info.height >> level).max(1),
                info.shape,
                format,
            );
            (0..size)
                .map(|i| (i * 41 + level as usize * 17 + 13) as u8)
                .collect()
        })
        .collect();
    let slices: Vec<_> = levels.iter().map(Vec::as_slice).collect();
    let input = WriteTexture {
        info,
        supercompression: scheme,
        levels: &slices,
        global_data: &[],
    };
    let file = write(&input).unwrap();
    assert_eq!(file, write(&input).unwrap());
    (file, levels)
}

#[test]
fn t_tex_01_native_round_trips() {
    use crate::Packed16::*;
    use PixelFormat::{Packed16 as Packed, *};
    let formats = [
        Bc1Rgb,
        Bc1Rgba,
        Bc2,
        Bc3,
        Bc4Unorm,
        Bc4Snorm,
        Bc5Unorm,
        Bc5Snorm,
        Bc7,
        Rgba8,
        Bgra8,
        R8,
        Packed(R5G6B5),
        Packed(A1R5G5B5),
        Packed(A4R4G4B4),
    ];
    for format in formats {
        for color_space in [ColorSpace::Linear, ColorSpace::Srgb] {
            for (shape, width, height) in [
                (TextureShape::D2, 7, 5),
                (TextureShape::Cube, 5, 5),
                (TextureShape::D2Array { layers: 3 }, 3, 7),
            ] {
                for count in [1, 3] {
                    for scheme in [Supercompression::None, Supercompression::Zstd] {
                        let info = TextureInfo {
                            color_space,
                            ..source_info(width, height, shape, Payload::Native(format))
                        };
                        let (file, levels) = native_bytes(info, format, count, scheme);
                        validate(&file).unwrap();
                        let texture = read(&file).unwrap();
                        assert_eq!(texture.info(), info);
                        assert_eq!(texture.supercompression(), scheme);
                        let caps = DeviceCaps {
                            bc: true,
                            r5g6b5: true,
                            a1r5g5b5: true,
                            a4r4g4b4: true,
                        };
                        let uploads = prepare(&texture, caps, Quality::High).unwrap();
                        assert_eq!(uploads.len(), count as usize);
                        for (index, (upload, original)) in uploads.iter().zip(&levels).enumerate() {
                            assert_eq!(upload.source_level, index as u32);
                            assert_eq!(
                                (upload.width, upload.height),
                                ((width >> index).max(1), (height >> index).max(1))
                            );
                            assert_eq!(upload.shape, shape);
                            assert_eq!(upload.color_space, color_space);
                            assert_eq!(upload.format, format);
                            assert_eq!(upload.bytes.as_ref(), original.as_slice());
                            assert_eq!(
                                upload.image_bytes * (shape.layers() * shape.faces()) as usize,
                                original.len()
                            );
                            assert_eq!(
                                matches!(upload.bytes, Cow::Borrowed(_)),
                                scheme == Supercompression::None
                            );
                        }
                    }
                }
            }
        }
    }
}

const ETC1S_RGB: &[u8] = include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-0-3.ktx2");
const ETC1S_RGBA: &[u8] = include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-1-3.ktx2");
const UASTC_RGBA: &[u8] = include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-1-3.ktx2");
const UASTC_ZSTD: &[u8] = include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-zstd.ktx2");

#[test]
fn t_tex_01_basis_round_trips_and_matches_khronos() {
    let cases = [
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-array.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-array-transcoded.ktx2").as_slice(),
            PixelFormat::Bc3,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-cube.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-cube-transcoded.ktx2").as_slice(),
            PixelFormat::Bc7,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-r.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-r-transcoded.ktx2").as_slice(),
            PixelFormat::Bc1Rgb,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-rg.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-rg-transcoded.ktx2").as_slice(),
            PixelFormat::Bc3,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-r.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-r-transcoded.ktx2").as_slice(),
            PixelFormat::Bc7,
        ),
        (
            ETC1S_RGB,
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-0-3-transcoded.ktx2").as_slice(),
            PixelFormat::Bc1Rgb,
        ),
        (
            ETC1S_RGBA,
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-1-3-transcoded.ktx2").as_slice(),
            PixelFormat::Bc3,
        ),
        (
            UASTC_RGBA,
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-1-3-transcoded.ktx2").as_slice(),
            PixelFormat::Bc7,
        ),
        (
            UASTC_ZSTD,
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-1-3-transcoded.ktx2").as_slice(),
            PixelFormat::Bc7,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-0-1.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-0-1-transcoded.ktx2").as_slice(),
            PixelFormat::Bc1Rgb,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-1-1.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/basis-lz-1-1-transcoded.ktx2").as_slice(),
            PixelFormat::Bc3,
        ),
        (
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-0-1.ktx2").as_slice(),
            include_bytes!("../fuzz/fuzz_targets/texture_fixtures/uastc-0-1-transcoded.ktx2").as_slice(),
            PixelFormat::Bc7,
        ),
    ];
    for (input, expected, format) in cases {
        let original = read(input).unwrap();
        let reference = read(expected).unwrap();
        assert_eq!(reference.levels().len(), original.levels().len());
        let assert_uploads = |texture: &Texture<'_>| {
            let prepared = prepare(texture, DeviceCaps::default(), Quality::High).unwrap();
            assert_eq!(prepared.len(), reference.levels().len());
            for (upload, level) in prepared.iter().zip(reference.levels()) {
                assert_eq!(upload.format, format);
                assert_eq!(upload.shape, reference.info().shape);
                assert_eq!(upload.color_space, original.info().color_space);
                assert_eq!((upload.width, upload.height), (level.width, level.height));
                assert_eq!(upload.bytes.as_ref(), level.stored_bytes);
            }
        };
        assert_uploads(&original);

        let unpacked: Vec<_> = original
            .levels()
            .iter()
            .map(|level| {
                if original.supercompression() == Supercompression::Zstd {
                    Cow::Owned(
                        zstd::bulk::decompress(level.stored_bytes, level.uncompressed_byte_length).unwrap(),
                    )
                } else {
                    Cow::Borrowed(level.stored_bytes)
                }
            })
            .collect();
        let levels: Vec<_> = unpacked.iter().map(Cow::as_ref).collect();
        let input = WriteTexture {
            info: original.info(),
            supercompression: original.supercompression(),
            levels: &levels,
            global_data: original.global_data(),
        };
        let output = write(&input).unwrap();
        assert_eq!(output, write(&input).unwrap());
        let reloaded = read(&output).unwrap();
        assert_eq!(original.info(), reloaded.info());
        assert_uploads(&reloaded);
    }
}

#[test]
fn t_tex_01_metadata_and_placeholder() {
    let metadata = Metadata {
        alpha: Some(AlphaHint::Mask),
        lowq_skip: Some(2),
        source: Some("test/é"),
        average_rgba: Some([36, 58, 79, 0]),
        orientation: Some("ru"),
        swizzle: Some("bgra"),
    };
    let format = PixelFormat::Bgra8;
    let info = TextureInfo {
        metadata,
        color_space: ColorSpace::Srgb,
        premultiplied_alpha: true,
        ..source_info(7, 5, TextureShape::D2, Payload::Native(format))
    };
    let (file, _) = native_bytes(info, format, 1, Supercompression::None);
    assert_eq!(read(&file).unwrap().info(), info);
    assert_eq!(
        read(&file).unwrap().info().metadata.placeholder_rgba(),
        [36, 58, 79, 0]
    );
    assert_eq!(Metadata::default().placeholder_rgba(), [128, 128, 128, 255]);
}

#[test]
fn t_tex_01_rejects_bad_ranges_headers_and_metadata() {
    let format = PixelFormat::Rgba8;
    let info = TextureInfo {
        metadata: Metadata {
            alpha: Some(AlphaHint::Blend),
            lowq_skip: Some(7),
            ..Metadata::default()
        },
        ..source_info(7, 5, TextureShape::D2, Payload::Native(format))
    };
    let (file, _) = native_bytes(info, format, 3, Supercompression::None);
    for prefix in 0..file.len() {
        assert!(
            read(&file[..prefix]).is_err(),
            "accepted a prefix of length {prefix}"
        );
    }
    for (field, value, diagnostic) in [
        (12, 147u32, "Vulkan format"),
        (16, 2, "typeSize"),
        (20, 0, "dimensions"),
        (24, 16_385, "dimension"),
        (28, 1, "2D"),
        (32, 2_049, "layer"),
        (36, 7, "face"),
        (36, 2, "2D"),
        (36, 6, "square"),
        (40, 16, "level count"),
        (40, 4, "mip level count"),
        (44, 3, "supercompression"),
        (44, 1, "BasisLZ"),
        (48, 0, "DFD"),
        (52, 20, "DFD"),
        (56, 0, "key/value"),
        (60, u32::MAX, "metadata"),
        (64, 1, "global data"),
        (80, u32::MAX, "offset"),
        (88, u32::MAX, "length"),
        (96, u32::MAX, "length"),
    ] {
        let mut corrupted = file.clone();
        corrupted[field..field + 4].copy_from_slice(&value.to_le_bytes());
        assert!(
            read(&corrupted).unwrap_err().to_string().contains(diagnostic),
            "{field}: {diagnostic}"
        );
    }
    let mut corrupted = file.clone();
    let metadata_value = file.windows(5).position(|s| s == b"blend").unwrap();
    corrupted[metadata_value] = b'z';
    assert!(read(&corrupted).unwrap_err().to_string().contains("cs.alpha"));
    let mut corrupted = file.clone();
    let skip_value = file.windows(3).position(|s| s == b"\x007\x00").unwrap() + 1;
    corrupted[skip_value] = b'-';
    assert!(read(&corrupted).unwrap_err().to_string().contains("cs.lowq_skip"));
    let mut corrupted = file.clone();
    let dfd = u32::from_le_bytes(file[48..52].try_into().unwrap()) as usize;
    corrupted[dfd + 14] = 3;
    assert!(
        read(&corrupted)
            .unwrap_err()
            .to_string()
            .contains("transfer function")
    );
    corrupted[dfd + 14] = 1;
    corrupted[dfd + 20] = 2;
    assert!(read(&corrupted).unwrap_err().to_string().contains("DFD layout"));
    let mut corrupted = file.clone();
    corrupted.push(0);
    assert!(read(&corrupted).unwrap_err().to_string().contains("trailing"));

    let (one, levels) = native_bytes(info, format, 1, Supercompression::None);
    let mut implicit = one.clone();
    implicit[40..44].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(read(&implicit).unwrap().levels()[0].stored_bytes, levels[0]);
    let mut oversized = one;
    oversized[20..24].copy_from_slice(&16_384u32.to_le_bytes());
    oversized[24..28].copy_from_slice(&16_384u32.to_le_bytes());
    assert!(matches!(read(&oversized), Err(Error::Limit("asset bytes"))));

    let file = vec![0; MAX_ASSET_BYTES + 1];
    assert!(matches!(read(&file), Err(Error::Limit("asset bytes"))));
}

#[test]
fn t_tex_01_rejects_invalid_compressed_data() {
    let mut file = UASTC_RGBA.to_vec();
    let offset = u64::from_le_bytes(file[80..88].try_into().unwrap()) as usize;
    let size = u64::from_le_bytes(file[88..96].try_into().unwrap()) as usize;
    file[offset..offset + size].fill(0x45); // Reserved UASTC mode prefix.
    assert!(read(&file).is_ok());
    assert!(validate(&file).unwrap_err().to_string().contains("UASTC"));

    let mut file = ETC1S_RGBA.to_vec();
    let global = u64::from_le_bytes(file[64..72].try_into().unwrap()) as usize;
    file[global + 24..global + 28].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(read(&file).unwrap_err().to_string().contains("slice"));

    let mut file = ETC1S_RGBA.to_vec();
    let first_endpoint = global + 20 + 3 * 20;
    file[first_endpoint..first_endpoint + 8].fill(0);
    assert!(read(&file).is_ok());
    assert!(validate(&file).unwrap_err().to_string().contains("codebook"));

    let mut file = ETC1S_RGBA.to_vec();
    let dfd = u32::from_le_bytes(file[48..52].try_into().unwrap()) as usize;
    file[dfd + 20..dfd + 28].fill(0);
    validate(&file).unwrap(); // Earlier KTX revisions used an unsized DFD layout.

    let format = PixelFormat::R8;
    let info = source_info(7, 5, TextureShape::D2, Payload::Native(format));
    let (mut file, _) = native_bytes(info, format, 1, Supercompression::Zstd);
    let last = file.last_mut().unwrap();
    *last ^= 1;
    assert!(read(&file).is_ok());
    assert!(validate(&file).unwrap_err().to_string().contains("zstd"));
    let offset = u64::from_le_bytes(file[80..88].try_into().unwrap()) as usize;
    file[offset] ^= 1;
    assert!(read(&file).unwrap_err().to_string().contains("zstd frame"));
}

#[test]
fn t_tex_02_bc1_through_bc3_are_byte_identical() {
    for format in [
        PixelFormat::Bc1Rgb,
        PixelFormat::Bc1Rgba,
        PixelFormat::Bc2,
        PixelFormat::Bc3,
    ] {
        let info = source_info(9, 5, TextureShape::D2Array { layers: 2 }, Payload::Native(format));
        for scheme in [Supercompression::None, Supercompression::Zstd] {
            let (file, input) = native_bytes(info, format, 3, scheme);
            let texture = read(&file).unwrap();
            let levels = prepare(&texture, DeviceCaps::default(), Quality::High).unwrap();
            for ((upload, original), source) in levels.iter().zip(&input).zip(texture.levels()) {
                assert_eq!(upload.bytes.as_ref(), original.as_slice());
                if scheme == Supercompression::None {
                    assert_eq!(source.stored_bytes.as_ptr(), upload.bytes.as_ptr());
                }
            }
        }
    }
}

#[test]
fn t_tex_03_quality_selects_expected_size() {
    let format = PixelFormat::R8;
    for (count, skip, expected) in [
        (4, None, [0, 1, 1]),
        (4, Some(0), [0, 1, 1]),
        (4, Some(2), [0, 1, 2]),
        (4, Some(99), [0, 1, 3]),
        (2, Some(3), [0, 1, 1]),
        (1, Some(3), [0, 0, 0]),
    ] {
        let info = TextureInfo {
            metadata: Metadata {
                lowq_skip: skip,
                ..Metadata::default()
            },
            ..source_info(9, 5, TextureShape::D2, Payload::Native(format))
        };
        let (file, _) = native_bytes(info, format, count, Supercompression::Zstd);
        let texture = read(&file).unwrap();
        for (quality, top) in [Quality::High, Quality::Medium, Quality::Low]
            .into_iter()
            .zip(expected)
        {
            assert_eq!(first_mip(count, quality, skip), top);
            let upload = prepare(&texture, DeviceCaps::default(), quality).unwrap();
            assert_eq!(upload.len(), (count - top) as usize);
            assert_eq!(upload[0].source_level, top);
            assert_eq!(
                (upload[0].width, upload[0].height),
                (9 >> top, (5u32 >> top).max(1))
            );
        }
    }
}

#[test]
fn t_tex_012_quality_reduces_at_upload_and_respects_the_short_side_floor() {
    let format = PixelFormat::R8;
    let caps = DeviceCaps::default();
    for (height, count, quality, expected) in [
        (32, 4, Quality::High, (64, 32)),
        (32, 4, Quality::Medium, (32, 16)),
        (31, 4, Quality::Medium, (64, 31)),
        (32, 4, Quality::Low, (32, 16)),
        (32, 1, Quality::Medium, (64, 32)),
        (8, 4, Quality::Medium, (64, 8)),
    ] {
        let info = TextureInfo {
            metadata: Metadata {
                lowq_skip: Some(3),
                ..Metadata::default()
            },
            ..source_info(64, height, TextureShape::D2, Payload::Native(format))
        };
        let (file, stored) = native_bytes(info, format, count, Supercompression::None);
        let texture = read(&file).unwrap();
        let upload = prepare_with_min_side(&texture, caps, quality, 16).unwrap();
        assert_eq!((upload[0].width, upload[0].height), expected);
        assert_eq!(texture.levels().len(), count as usize);
        for (mip, original) in texture.levels().iter().zip(stored) {
            assert_eq!(mip.stored_bytes, original);
        }
    }
}

#[test]
fn t_tex_01_all_packed_pixels_expand_exactly() {
    fn replicated(word: u16, shift: u32, width: u32) -> u8 {
        let mut result = 0;
        for bit in 0..8 {
            let input_bit = shift + width - 1 - (bit % width);
            result = (result << 1) | ((word >> input_bit) as u8 & 1);
        }
        result
    }
    let raw: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
    for (format, r, g, b, a) in [
        (Packed16::R5G6B5, (11, 5), (5, 6), (0, 5), None),
        (Packed16::A1R5G5B5, (10, 5), (5, 5), (0, 5), Some((15, 1))),
        (Packed16::A4R4G4B4, (8, 4), (4, 4), (0, 4), Some((12, 4))),
    ] {
        let expected: Vec<_> = (0..=u16::MAX)
            .flat_map(|word| {
                let channel = |(shift, width)| replicated(word, shift, width);
                let expected = [channel(r), channel(g), channel(b), a.map_or(255, channel)];
                assert_eq!(
                    expand_packed_pixel(format, word),
                    expected,
                    "{format:?}: {word:04x}"
                );
                expected
            })
            .collect();
        for scheme in [Supercompression::None, Supercompression::Zstd] {
            let info = source_info(
                256,
                256,
                TextureShape::D2,
                Payload::Native(PixelFormat::Packed16(format)),
            );
            let file = write(&WriteTexture {
                info,
                supercompression: scheme,
                levels: &[&raw],
                global_data: &[],
            })
            .unwrap();
            let texture = read(&file).unwrap();
            let upload = prepare(&texture, DeviceCaps::default(), Quality::High).unwrap();
            assert_eq!(upload[0].format, PixelFormat::Rgba8);
            assert_eq!(upload[0].bytes.as_ref(), expected);
        }
    }
    let texture = read(ETC1S_RGB).unwrap();
    let caps = DeviceCaps {
        bc: false,
        ..DeviceCaps::default()
    };
    assert!(matches!(
        prepare(&texture, caps, Quality::High),
        Err(Error::DeviceWithoutBc)
    ));
}
