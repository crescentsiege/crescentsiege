#![allow(clippy::panic)]
use super::{BASE, blob, build, cmd, compose, dated, descriptor, failed, put, snapshot, success};
use cs_formats::texture::{
    self, ColorSpace, DeviceCaps, Etc1sChannels, Payload, PixelFormat, Quality, TextureShape, UastcChannels,
    UploadLevel,
};
use cs_pack_core::{AssetId, AssetKind, BlobHash, BlobStore, Limits, PackageManifest, Role};
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use serde_json::{Value, json};
use std::{fmt::Write as _, fs, path::Path};

fn png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(pixels, width, height, ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

fn package(root: &Path) -> (BlobStore, PackageManifest) {
    let store = BlobStore::new(root, Limits::default());
    let index = fs::read_to_string(root.join("packages/base/1.0.0.manifest")).unwrap();
    let manifest = PackageManifest::read(&store, index.trim().parse().unwrap()).unwrap();
    (store, manifest)
}

fn asset(store: &BlobStore, manifest: &PackageManifest, id: &str) -> Vec<u8> {
    let id: AssetId = id.parse().unwrap();
    let entry = manifest.assets().iter().find(|entry| entry.id == id).unwrap();
    assert_eq!(entry.kind, AssetKind::Texture);
    assert_eq!(entry.format, u32::from(texture::FORMAT_VERSION));
    store.read_asset(entry).unwrap()
}

#[test]
fn t_pkg_05_diff_lists_four_update_objects_and_retention() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let old = dir.path().join("old");
    let new = dir.path().join("new");
    descriptor(
        &input,
        "base",
        r#"
[textures]
"textures/*.png" = { encode = "rgba8", mips = false }
"#,
    );
    put(&input, "textures/changed.png", png(1, 1, &[255, 0, 0, 255]));
    put(&input, "textures/first.png", png(1, 1, &[0, 0, 255, 255]));
    put(&input, "textures/second.png", png(1, 1, &[255, 255, 0, 255]));
    let old_manifest: BlobHash = success(&mut build(&input, &old)).trim().parse().unwrap();
    success(dated(&mut compose(&old, 1, &[BASE])));

    put(&input, "textures/changed.png", png(1, 1, &[0, 255, 0, 255]));
    let new_manifest: BlobHash = success(&mut build(&input, &new)).trim().parse().unwrap();
    success(dated(&mut compose(&new, 2, &[BASE])));

    let changed = "textures/changed.ktx2";
    let (old_store, old_package) = package(&old);
    let (new_store, new_package) = package(&new);
    let old_texture = BlobHash::digest(&asset(&old_store, &old_package, changed));
    let new_texture = BlobHash::digest(&asset(&new_store, &new_package, changed));
    let manifest_size = fs::metadata(blob(&new, new_manifest)).unwrap().len();
    let texture_size = fs::metadata(blob(&new, new_texture)).unwrap().len();
    let mut unreferenced = [old_manifest.to_string(), old_texture.to_string()];
    unreferenced.sort_unstable();

    let output = success(cmd().arg("diff").arg(old).arg(new).args(["--channel", "test"]));
    let (_, objects) = output.split_once("\nupdate_objects\n").unwrap();
    let (update, retention) = objects.split_once("\n\nunreferenced_blobs\n").unwrap();
    assert_eq!(
        update.lines().collect::<Vec<_>>(),
        [
            "release_file\tchannels/test.release".to_owned(),
            "release_file\tchannels/test.release.sig".to_owned(),
            format!("package_manifest\t{new_manifest}\t{manifest_size}"),
            format!("asset_blob\t{new_texture}\t{texture_size}"),
        ]
    );
    assert_eq!(retention, unreferenced.join("\n") + "\n");
}

#[test]
fn t_tex_030_031_arch_031_all_encodings_validate_prepare_and_rebuild() {
    use Payload::Native;
    use PixelFormat::*;

    const W: u32 = 19;
    const H: u32 = 13;
    let original: Vec<_> = (0..H as u8)
        .flat_map(|y| {
            (0..W as u8).map(move |x| {
                [
                    35 + 7 * x,
                    45 + 5 * x + 3 * y,
                    60 + 5 * y + 3 * x,
                    48 + 10 * x + 2 * y,
                ]
            })
        })
        .collect();
    let png = png(W, H, original.as_flattened());
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    let replay = dir.path().join("replay");
    let mut rules = String::from("[textures]\n");
    let cases = [
        ("basis-etc1s", Payload::Etc1s(Etc1sChannels::Rgba), Bc3, 25.0),
        ("basis-uastc", Payload::Uastc(UastcChannels::Rgba), Bc7, 32.0),
        ("bc7", Native(Bc7), Bc7, 34.0),
        ("bc1", Native(Bc1Rgba), Bc1Rgba, 28.0),
        ("bc3", Native(Bc3), Bc3, 29.0),
        ("bc4", Native(Bc4Unorm), Bc4Unorm, 38.0),
        ("bc5", Native(Bc5Unorm), Bc5Unorm, 38.0),
        ("rgba8", Native(Rgba8), Rgba8, f64::INFINITY),
    ];
    let mut expected = Vec::new();
    for (encode, payload, upload_format, min_psnr) in cases {
        for mips in [false, true] {
            for (space, color_space) in [("srgb", ColorSpace::Srgb), ("linear", ColorSpace::Linear)] {
                let stem = format!("textures/{encode}-{space}-{mips}");
                let source = format!("{stem}.png");
                put(&input, &source, &png);
                writeln!(
                    rules,
                    "{source:?} = {{ encode = {encode:?}, mips = {mips}, color_space = {space:?} }}"
                )
                .unwrap();
                expected.push((stem, json!({"tool": "cs-pack", "source": source, "encode": encode, "mips": mips, "color_space": space}), color_space, payload, upload_format, min_psnr, mips));
            }
        }
    }
    descriptor(&input, "base", &rules);
    assert_eq!(
        success(&mut build(&input, &first)),
        success(&mut build(&input, &second))
    );
    assert_eq!(snapshot(&first), snapshot(&second));

    let (store, manifest) = package(&first);
    assert_eq!(manifest.assets().len(), expected.len());
    let mut replay_rules = String::from("[textures]\n");
    for (stem, metadata, color_space, payload, upload_format, min_psnr, mips) in expected {
        let bytes = asset(&store, &manifest, &format!("{stem}.ktx2"));
        texture::validate(&bytes).unwrap();
        let texture = texture::read(&bytes).unwrap();
        let info = texture.info();
        assert_eq!((info.width, info.height, info.shape), (W, H, TextureShape::D2));
        assert_eq!((info.payload, info.color_space), (payload, color_space), "{stem}");
        let upload = texture::prepare(&texture, DeviceCaps::default(), Quality::High).unwrap();
        assert_eq!(upload.len(), if mips { 5 } else { 1 }, "{stem}");
        for (index, (upload, stored)) in upload.iter().zip(texture.levels()).enumerate() {
            let dimensions = ((W >> index).max(1), (H >> index).max(1));
            assert_eq!((stored.width, stored.height), dimensions);
            assert_eq!((upload.width, upload.height), dimensions);
            assert_eq!(upload.format, upload_format, "{stem}");
            assert_eq!(upload.color_space, color_space);
            assert_eq!(upload.bytes.len(), upload.image_bytes);
        }
        if upload_format == Rgba8 {
            assert_eq!(upload[0].bytes.as_ref(), original.as_flattened(), "{stem}");
        } else {
            let psnr = decoded_psnr(&upload[0], &original);
            assert!(psnr >= min_psnr, "{stem}: {psnr:.2} dB < {min_psnr} dB");
        }

        let recorded: Value = serde_json::from_str(info.metadata.source.unwrap()).unwrap();
        assert_eq!(recorded, metadata);
        writeln!(
            replay_rules,
            "{} = {{ encode = {}, mips = {}, color_space = {} }}",
            recorded["source"], recorded["encode"], recorded["mips"], recorded["color_space"]
        )
        .unwrap();
    }
    descriptor(&input, "base", &replay_rules);
    success(&mut build(&input, &replay));
    assert_eq!(snapshot(&first), snapshot(&replay));
}

fn decoded_psnr(level: &UploadLevel<'_>, original: &[[u8; 4]]) -> f64 {
    use PixelFormat::*;
    let (_, _, block_bytes) = level.format.block_layout();
    let channels = match level.format {
        Bc4Unorm => 1,
        Bc5Unorm => 2,
        _ => 4,
    };
    let mut sum_squared_error = 0.0;
    let mut samples = 0;
    for (index, encoded) in level.bytes.chunks_exact(block_bytes as usize).enumerate() {
        let mut block = [0; 64];
        match level.format {
            Bc1Rgb | Bc1Rgba => bcdec_rs::bc1(encoded, &mut block, 16),
            Bc3 => bcdec_rs::bc3(encoded, &mut block, 16),
            Bc4Unorm => bcdec_rs::bc4(encoded, &mut block, 4, false),
            Bc5Unorm => bcdec_rs::bc5(encoded, &mut block, 8, false),
            Bc7 => bcdec_rs::bc7(encoded, &mut block, 16),
            format => panic!("unexpected upload format {format:?}"),
        }
        let blocks_wide = level.width.div_ceil(4) as usize;
        for (offset, pixel) in block.chunks_exact(channels).take(16).enumerate() {
            let x = (index % blocks_wide) * 4 + offset % 4;
            let y = (index / blocks_wide) * 4 + offset / 4;
            if x >= level.width as usize || y >= level.height as usize {
                continue;
            }
            let mut source = original[y * level.width as usize + x];
            if level.format == Bc1Rgba {
                source[3] = if source[3] < 128 { 0 } else { 255 };
                assert_eq!(pixel[3], source[3], "incorrect BC1 alpha at {x},{y}");
                if source[3] == 0 {
                    continue;
                }
            }
            for (&actual, expected) in pixel.iter().zip(source) {
                sum_squared_error += (f64::from(actual) - f64::from(expected)).powi(2);
                samples += 1;
            }
        }
    }
    10.0 * (255.0_f64.powi(2) * f64::from(samples) / sum_squared_error).log10()
}

#[test]
fn t_tex_030_texture_rules_use_source_paths_last_match_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(
        &input,
        "base",
        r#"
[roles]
client = ["textures/*.png"]
[textures]
"textures/specific.png" = { encode = "bc7", mips = false, color_space = "linear" }
"textures/*.png" = { encode = "rgba8" }
"textures/specific.ktx2" = { encode = "bc3" }
"textures/bw-linear.png" = { encode = "rgba8", color_space = "linear" }
"#,
    );
    let pixels = [
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        [0, 0, 0, 0],
        [255, 255, 255, 255],
    ];
    let png = png(2, 2, pixels.as_flattened());
    for path in ["textures/specific.png", "textures/bw-linear.png", "default.png"] {
        put(&input, path, &png);
    }
    success(&mut build(&input, &out));
    let (store, manifest) = package(&out);
    let rgba8 = Payload::Native(PixelFormat::Rgba8);
    for (id, payload, space, mip) in [
        (
            "textures/specific.ktx2",
            rgba8,
            ColorSpace::Srgb,
            Some([188, 188, 188, 128]),
        ),
        (
            "textures/bw-linear.ktx2",
            rgba8,
            ColorSpace::Linear,
            Some([128; 4]),
        ),
        (
            "default.ktx2",
            Payload::Etc1s(Etc1sChannels::Rgba),
            ColorSpace::Srgb,
            None,
        ),
    ] {
        let bytes = asset(&store, &manifest, id);
        let texture = texture::read(&bytes).unwrap();
        assert_eq!(
            (texture.info().payload, texture.info().color_space),
            (payload, space)
        );
        assert_eq!(texture.levels().len(), 2);
        if let Some(pixel) = mip {
            let actual = texture.levels()[1].stored_bytes;
            // Allow one quantization step in the resampler's alpha and RGB rounding.
            assert!(
                actual.iter().zip(pixel).all(|(&a, b)| a.abs_diff(b) <= 1),
                "{actual:?}"
            );
        }
    }
    let explicit = manifest
        .assets()
        .iter()
        .find(|entry| entry.id.as_str() == "textures/specific.ktx2")
        .unwrap();
    assert_eq!(explicit.role, Role::Client);
}

#[test]
fn t_tex_030_box_mips_include_odd_texels_and_filter_alpha_linearly() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "[textures]\n\"**\" = { encode = \"rgba8\" }\n");
    let pixels = [[0; 4], [0; 4], [255; 4], [0; 4], [255; 4]];
    put(&input, "row.png", png(5, 1, pixels.as_flattened()));
    put(&input, "column.png", png(1, 5, pixels.as_flattened()));
    success(&mut build(&input, &out));
    let (store, manifest) = package(&out);
    for (id, size) in [("row.ktx2", (2, 1)), ("column.ktx2", (1, 2))] {
        let bytes = asset(&store, &manifest, id);
        let texture = texture::read(&bytes).unwrap();
        assert_eq!(texture.levels().len(), 3);
        let mip = &texture.levels()[1];
        assert_eq!((mip.width, mip.height), size);
        // The centered white texel contributes half its area to each box.
        assert_eq!(mip.stored_bytes, [124, 124, 124, 51, 203, 203, 203, 153]);
    }
}

#[test]
fn t_tex_030_png_matches_uncompressed_and_rle_tga_with_different_origins() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(
        &input,
        "base",
        "[textures]\n\"**\" = { encode = \"rgba8\", mips = false }\n",
    );
    let a = [10, 11, 12, 13];
    let b = [20, 21, 22, 23];
    let c = [30, 31, 32, 33];
    let pixels = [a, a, b, c, b, c];
    put(&input, "original.png", png(3, 2, pixels.as_flattened()));
    let bgra = |[r, g, b, a]: [u8; 4]| [b, g, r, a];
    let mut tga = vec![0; 18];
    tga[2] = 2;
    tga[12] = 3;
    tga[14] = 2;
    tga[16] = 32;
    tga[17] = 0x08; // Bottom left, 8 alpha bits.
    tga.extend([c, b, c, a, a, b].into_iter().flat_map(bgra));
    put(&input, "uncompressed.tga", &tga);
    tga.truncate(18);
    tga[2] = 10;
    tga[17] = 0x38; // Top right, 8 alpha bits.
    tga.extend([0, b[2], b[1], b[0], b[3], 0x81]);
    tga.extend(bgra(a));
    tga.push(2);
    tga.extend([c, b, c].into_iter().flat_map(bgra));
    put(&input, "rle.tga", &tga);
    success(&mut build(&input, &out));
    let (store, manifest) = package(&out);
    for id in ["original.ktx2", "uncompressed.ktx2", "rle.ktx2"] {
        let bytes = asset(&store, &manifest, id);
        let texture = texture::read(&bytes).unwrap();
        let levels = texture::prepare(&texture, DeviceCaps::default(), Quality::High).unwrap();
        assert_eq!(levels[0].bytes.as_ref(), pixels.as_flattened(), "{id}");
    }
}

#[test]
fn t_tex_030_colliding_texture_ids_name_both_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    put(&input, "same.png", []);
    for other in ["same.ktx2", "same.tga"] {
        put(&input, other, []);
        failed(
            &mut build(&input, &out),
            &["same.png", other, "both produce asset same.ktx2"],
        );
        fs::remove_file(input.join(other)).unwrap();
    }
    assert!(!out.join("packages/base/1.0.0.manifest").exists());
}

#[test]
fn t_pkg_091_precompiled_textures_and_sequences_are_validated_and_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let out = dir.path().join("out");
    descriptor(&input, "base", "");
    let ktx = texture::write(&texture::WriteTexture {
        info: texture::TextureInfo {
            width: 4,
            height: 2,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: texture::Metadata::default(),
        },
        supercompression: texture::Supercompression::None,
        levels: &[&[17; 4 * 2 * 4], &[33; 2 * 4], &[65; 4]],
        global_data: &[],
    })
    .unwrap();
    put(&input, "frame.ktx2", &ktx);
    put(
        &input,
        "animation.cstexseq",
        "frames = []\nframe_rate = 1\nloop_mode = 'loop'\n",
    );
    failed(
        &mut build(&input, &out),
        &["animation.cstexseq", "texture sequence frames"],
    );
    let sequence = "frames = ['frame.ktx2']\nframe_rate = 1\nloop_mode = 'loop'\n";
    put(&input, "animation.cstexseq", sequence);
    success(&mut build(&input, &out));
    let (store, manifest) = package(&out);
    assert_eq!(asset(&store, &manifest, "frame.ktx2"), ktx);
    assert_eq!(
        asset(&store, &manifest, "animation.cstexseq"),
        sequence.as_bytes()
    );
}
