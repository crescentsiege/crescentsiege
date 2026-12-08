#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cs_formats::texture::{
    ColorSpace, Metadata, Packed16, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape,
    WriteTexture, expand_packed_pixel, write,
};
use cs_platform::window::PixelSize;
use cs_render::resources::AssetId;
use cs_render::testing::{Tolerance, assert_matches, assert_matches_with_tolerance};
use cs_render::wgpu;
use cs_render::{
    Color, ColourPipeline, GpuDevice, LoadState, OffscreenTarget, RenderOptions, RgbaImage, TextureCache,
    TextureCacheConfig, TextureHandle, TextureViewKind,
};

const FIXTURE_ETC1S_RGB_1: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-0-1.ktx2");
const FIXTURE_ETC1S_RGB_1_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-0-1-transcoded.ktx2");
const FIXTURE_ETC1S_RGB_3: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-0-3.ktx2");
const FIXTURE_ETC1S_RGB_3_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-0-3-transcoded.ktx2");
const FIXTURE_ETC1S_RGBA_1: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-1-1.ktx2");
const FIXTURE_ETC1S_RGBA_1_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-1-1-transcoded.ktx2");
const FIXTURE_ETC1S_RGBA_3: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-1-3.ktx2");
const FIXTURE_ETC1S_RGBA_3_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-lz-1-3-transcoded.ktx2");
const FIXTURE_UASTC_RGB_1: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-0-1.ktx2");
const FIXTURE_UASTC_RGB_1_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-0-1-transcoded.ktx2");
const FIXTURE_UASTC_RGBA_3: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-1-3.ktx2");
const FIXTURE_UASTC_RGBA_3_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-1-3-transcoded.ktx2");
const FIXTURE_UASTC_ZSTD: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-zstd.ktx2");
const FIXTURE_BASIS_R: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-r.ktx2");
const FIXTURE_BASIS_R_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-r-transcoded.ktx2");
const FIXTURE_BASIS_RG: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-rg.ktx2");
const FIXTURE_BASIS_RG_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-rg-transcoded.ktx2");
const FIXTURE_UASTC_R: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-r.ktx2");
const FIXTURE_UASTC_R_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-r-transcoded.ktx2");
const FIXTURE_UASTC_CUBE: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-cube.ktx2");
const FIXTURE_UASTC_CUBE_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/uastc-cube-transcoded.ktx2");
const FIXTURE_BASIS_ARRAY: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-array.ktx2");
const FIXTURE_BASIS_ARRAY_REF: &[u8] =
    include_bytes!("../../cs-formats/fuzz/fuzz_targets/texture_fixtures/basis-array-transcoded.ktx2");

fn asset_id(s: &str) -> AssetId {
    s.parse().unwrap()
}

fn cache_from_map(
    gpu: &GpuDevice,
    config: TextureCacheConfig,
    assets: HashMap<AssetId, Vec<u8>>,
) -> TextureCache {
    let assets = Arc::new(assets);
    TextureCache::new(gpu.clone(), config, move |id| {
        assets
            .get(id)
            .cloned()
            .ok_or_else(|| format!("missing test asset {id}"))
    })
    .unwrap()
}

fn pump_until_ready(cache: &mut TextureCache, handle: &TextureHandle) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while handle.state() == LoadState::Loading {
        assert!(Instant::now() < deadline, "timed out waiting for {}", handle.id());
        cache.upload_frame().unwrap();
        if handle.state() == LoadState::Loading {
            // Sleep until a worker result or queued upload is ready instead of spinning.
            let remaining = deadline.saturating_duration_since(Instant::now());
            let progress = cache
                .wait_for_worker(remaining)
                .unwrap_or_else(|error| panic!("timed out waiting for {}: {error}", handle.id()));
            assert!(
                progress,
                "{} is still loading but nothing is pending",
                handle.id()
            );
        }
    }
    assert_eq!(
        handle.state(),
        LoadState::Ready,
        "texture {} failed to load",
        handle.id()
    );
}

struct ReadbackLevel {
    mip_level: u32,
    physical_width: u32,
    physical_height: u32,
    layers: u32,
    row_bytes: usize,
    block_rows: u32,
}

fn read_back_texture_level(gpu: &GpuDevice, texture: &wgpu::Texture, spec: ReadbackLevel) -> Vec<u8> {
    let ReadbackLevel {
        mip_level,
        physical_width,
        physical_height,
        layers,
        row_bytes,
        block_rows,
    } = spec;
    let device = gpu.device();
    let padded_row =
        (row_bytes as u32).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let slice_stride = u64::from(padded_row) * u64::from(block_rows);
    let buffer_size = slice_stride * u64::from(layers);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("bc readback"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("bc readback copy"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(block_rows),
            },
        },
        wgpu::Extent3d {
            width: physical_width,
            height: physical_height,
            depth_or_array_layers: layers,
        },
    );
    let (tx, rx) = mpsc::channel();
    encoder.map_buffer_on_submit(&buffer, wgpu::MapMode::Read, .., move |status| {
        let _ = tx.send(status);
    });
    let submission = gpu.queue().submit([encoder.finish()]);
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(10)),
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(10))
        .expect("the readback mapping did not complete within 10 s")
        .unwrap();

    let mut out = Vec::with_capacity(row_bytes * block_rows as usize * layers as usize);
    {
        let mapped = buffer.slice(..).get_mapped_range().unwrap();
        for layer in 0..layers as usize {
            let layer_start = layer * slice_stride as usize;
            for row in 0..block_rows as usize {
                let start = layer_start + row * padded_row as usize;
                out.extend_from_slice(&mapped[start..start + row_bytes]);
            }
        }
    }
    buffer.unmap();
    out
}

fn render_2d_quad(
    gpu: &GpuDevice,
    options: RenderOptions,
    size: PixelSize,
    view: &wgpu::TextureView,
    uv_scale: [f32; 2],
    snorm_remap: bool,
) -> RgbaImage {
    let mut target = OffscreenTarget::with_device(gpu, size, options).unwrap();
    let device = gpu.device();
    let wgsl = format!(
        r"
        @group(0) @binding(0) var tex: texture_2d<f32>;
        @group(0) @binding(1) var samp: sampler;

        struct VsOut {{
            @builtin(position) pos: vec4f,
            @location(0) uv: vec2f,
        }}

        @vertex
        fn vs(@builtin(vertex_index) i: u32) -> VsOut {{
            let pos = array(
                vec2f(-1.0,  1.0),
                vec2f( 1.0,  1.0),
                vec2f(-1.0, -1.0),
                vec2f(-1.0, -1.0),
                vec2f( 1.0,  1.0),
                vec2f( 1.0, -1.0),
            );
            let uv = array(
                vec2f(0.0, 0.0),
                vec2f(1.0, 0.0),
                vec2f(0.0, 1.0),
                vec2f(0.0, 1.0),
                vec2f(1.0, 0.0),
                vec2f(1.0, 1.0),
            );
            var out: VsOut;
            out.pos = vec4f(pos[i], 0.0, 1.0);
            out.uv = uv[i] * vec2f({ux:?}, {uy:?});
            return out;
        }}

        @fragment
        fn fs(in: VsOut) -> @location(0) vec4f {{
            let c = textureSampleLevel(tex, samp, in.uv, 0.0);
            {remap}
        }}
        ",
        ux = uv_scale[0],
        uy = uv_scale[1],
        remap = if snorm_remap {
            "return vec4f(c.r * 0.5 + 0.5, c.g * 0.5 + 0.5, 0.0, 1.0);"
        } else {
            "return c;"
        }
    );
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("quad sample shader"),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("quad sample pipeline"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            targets: &[Some(options.color_pipeline.scene_format().into())],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("nearest clamp"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("quad texture bind group"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });
    target
        .render(Color::TRANSPARENT, |pass| {
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..6, 0..1);
        })
        .unwrap();
    target.read_back().unwrap()
}

fn build_ktx2(
    width: u32,
    height: u32,
    shape: TextureShape,
    format: PixelFormat,
    color_space: ColorSpace,
    scheme: Supercompression,
    levels: &[&[u8]],
) -> Vec<u8> {
    write(&WriteTexture {
        info: TextureInfo {
            width,
            height,
            shape,
            payload: Payload::Native(format),
            color_space,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata::default(),
        },
        supercompression: scheme,
        levels,
        global_data: &[],
    })
    .unwrap()
}

fn rgb565(r5: u8, g6: u8, b5: u8) -> u16 {
    (u16::from(r5 & 0x1f) << 11) | (u16::from(g6 & 0x3f) << 5) | u16::from(b5 & 0x1f)
}

fn expand5(v: u8) -> u8 {
    let v = v & 0x1f;
    (v << 3) | (v >> 2)
}

fn expand6(v: u8) -> u8 {
    let v = v & 0x3f;
    (v << 2) | (v >> 4)
}

/// Solid 4×4 BC1 block (c0 > c1 => opaque 4-colour mode, all indices = 0 => exact c0).
fn bc1_solid_opaque(r5: u8, g6: u8, b5: u8) -> ([u8; 8], [u8; 4]) {
    let c0 = rgb565(r5, g6, b5);
    assert!(c0 > 0, "c0 must exceed c1=0 for opaque mode");
    let mut block = [0u8; 8];
    block[0..2].copy_from_slice(&c0.to_le_bytes());
    block[2..4].copy_from_slice(&0u16.to_le_bytes());
    (block, [expand5(r5), expand6(g6), expand5(b5), 255])
}

/// Solid 4×4 BC1 punch-through transparent block (c0 <= c1, all indices = 3 => RGBA(0,0,0,0)).
fn bc1_solid_transparent() -> ([u8; 8], [u8; 4]) {
    let mut block = [0u8; 8];
    block[0..2].copy_from_slice(&0u16.to_le_bytes());
    block[2..4].copy_from_slice(&1u16.to_le_bytes());
    block[4..8].fill(0xFF); // all 2-bit indices = 3
    (block, [0, 0, 0, 0])
}

/// Solid 4×4 BC2 block with explicit 4-bit alpha `a4`.
fn bc2_solid(r5: u8, g6: u8, b5: u8, a4: u8) -> ([u8; 16], [u8; 4]) {
    let (colour, mut rgba) = bc1_solid_opaque(r5, g6, b5);
    let a4 = a4 & 0x0f;
    let packed_byte = (a4 << 4) | a4;
    let mut block = [0u8; 16];
    block[0..8].fill(packed_byte);
    block[8..16].copy_from_slice(&colour);
    rgba[3] = packed_byte;
    (block, rgba)
}

/// Solid 4×4 BC3 block with exact 8-bit alpha `a0` (indices = 0).
fn bc3_solid(r5: u8, g6: u8, b5: u8, a0: u8) -> ([u8; 16], [u8; 4]) {
    let (colour, mut rgba) = bc1_solid_opaque(r5, g6, b5);
    let mut block = [0u8; 16];
    block[0] = a0;
    block[1] = 0;
    // bytes 2..8 = 0 => all 3-bit indices = 0 => a0
    block[8..16].copy_from_slice(&colour);
    rgba[3] = a0;
    (block, rgba)
}

/// Solid 4×4 BC4 block (index 0 => endpoint `v0`).
fn bc4_solid(v0: u8) -> [u8; 8] {
    let mut block = [0u8; 8];
    block[0] = v0;
    block[1] = 0;
    block
}

/// Solid 4×4 BC7 Mode 6 block. Exact for any RGBA8 colour whose four channels share the same LSB.
fn bc7_mode6_solid(rgba: [u8; 4]) -> [u8; 16] {
    let p = u128::from(rgba[0] & 1);
    for ch in rgba {
        assert_eq!(u128::from(ch & 1), p, "Mode 6 shares one p-bit across RGBA");
    }
    let r = u128::from(rgba[0] >> 1);
    let g = u128::from(rgba[1] >> 1);
    let b = u128::from(rgba[2] >> 1);
    let a = u128::from(rgba[3] >> 1);
    let bits: u128 = (1u128 << 6)
        | (r << 7)
        | (r << 14)
        | (g << 21)
        | (g << 28)
        | (b << 35)
        | (b << 42)
        | (a << 49)
        | (a << 56)
        | (p << 63)
        | (p << 64);
    bits.to_le_bytes()
}

fn image_from_2x2_blocks(block_colours: [[u8; 4]; 4]) -> RgbaImage {
    let mut rgba = Vec::with_capacity(8 * 8 * 4);
    for y in 0..8 {
        for x in 0..8 {
            let idx = (y / 4) * 2 + (x / 4);
            rgba.extend_from_slice(&block_colours[idx]);
        }
    }
    RgbaImage {
        width: 8,
        height: 8,
        rgba,
    }
}

#[test]
fn t_tex_02_bc1_through_bc3_gpu_readback_is_byte_identical() {
    common::gpu_test("t_tex_02_bc1_through_bc3_gpu_readback_is_byte_identical", || {
        let gpu = GpuDevice::headless().unwrap();
        let config = TextureCacheConfig {
            extra_usage: wgpu::TextureUsages::COPY_SRC,
            ..Default::default()
        };

        struct ExpectedBcCase {
            id: AssetId,
            shape: TextureShape,
            format: PixelFormat,
            width: u32,
            height: u32,
            levels: Vec<Vec<u8>>,
        }

        let mut assets = HashMap::new();
        let mut expected_levels: Vec<ExpectedBcCase> = Vec::new();

        for (fmt_idx, format) in [
            PixelFormat::Bc1Rgb,
            PixelFormat::Bc1Rgba,
            PixelFormat::Bc2,
            PixelFormat::Bc3,
        ]
        .into_iter()
        .enumerate()
        {
            for (case_idx, (width, height, shape, mip_count, scheme)) in [
                (12u32, 8u32, TextureShape::D2, 4u32, Supercompression::None),
                (
                    9,
                    5,
                    TextureShape::D2Array { layers: 2 },
                    3,
                    Supercompression::Zstd,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let (bw, bh, block_bytes) = format.block_layout();
                let layers = shape.layers() * shape.faces();
                let levels: Vec<Vec<u8>> = (0..mip_count)
                    .map(|mip| {
                        let mw = (width >> mip).max(1);
                        let mh = (height >> mip).max(1);
                        let size = (mw.div_ceil(bw) * mh.div_ceil(bh) * block_bytes * layers) as usize;
                        (0..size)
                            .map(|i| {
                                ((i * 53 + mip as usize * 29 + fmt_idx * 11 + case_idx * 7) & 0xff) as u8
                            })
                            .collect()
                    })
                    .collect();
                let slices: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
                let ktx2 = build_ktx2(width, height, shape, format, ColorSpace::Srgb, scheme, &slices);
                let id = asset_id(&format!("bc/fmt{fmt_idx}_case{case_idx}.ktx2"));
                assets.insert(id.clone(), ktx2);
                expected_levels.push(ExpectedBcCase {
                    id,
                    shape,
                    format,
                    width,
                    height,
                    levels,
                });
            }
        }

        let mut cache = cache_from_map(&gpu, config, assets);
        for ExpectedBcCase {
            id,
            shape,
            format,
            width,
            height,
            levels,
        } in expected_levels
        {
            let handle = cache.load_with_kind(id.clone(), TextureViewKind::from_shape(shape));
            pump_until_ready(&mut cache, &handle);
            let gpu_tex = handle.texture().unwrap();
            let (bw, bh, block_bytes) = format.block_layout();
            let layers = shape.layers() * shape.faces();
            for (mip, expected) in levels.iter().enumerate() {
                let mw = (width >> mip).max(1);
                let mh = (height >> mip).max(1);
                let blocks_x = mw.div_ceil(bw);
                let blocks_y = mh.div_ceil(bh);
                let actual = read_back_texture_level(
                    &gpu,
                    &gpu_tex,
                    ReadbackLevel {
                        mip_level: mip as u32,
                        physical_width: blocks_x * bw,
                        physical_height: blocks_y * bh,
                        layers,
                        row_bytes: (blocks_x * block_bytes) as usize,
                        block_rows: blocks_y,
                    },
                );
                assert_eq!(
                    actual, *expected,
                    "T-TEX-02 mismatch for {id} ({format:?}) mip {mip}"
                );
            }
        }
    });
}

#[test]
fn t_tex_01_render_uncompressed_and_packed16_payloads() {
    common::gpu_test("t_tex_01_render_uncompressed_and_packed16_payloads", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(7, 5); // Non-POT, non-square (TEX-013)
        let mut assets = HashMap::new();
        let mut cases: Vec<(&str, AssetId, RgbaImage)> = Vec::new();

        // RGBA8
        let mut rgba_bytes = Vec::new();
        for y in 0..size.height {
            for x in 0..size.width {
                rgba_bytes.extend_from_slice(&[
                    (20 + x * 30) as u8,
                    (40 + y * 45) as u8,
                    (200 - x * 15) as u8,
                    (100 + (x + y) * 12) as u8,
                ]);
            }
        }
        let id = asset_id("payloads/rgba8.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                size.width,
                size.height,
                TextureShape::D2,
                PixelFormat::Rgba8,
                ColorSpace::Linear,
                Supercompression::None,
                &[&rgba_bytes],
            ),
        );
        cases.push((
            "t_tex_01_rgba8",
            id,
            RgbaImage {
                width: size.width,
                height: size.height,
                rgba: rgba_bytes.clone(),
            },
        ));

        // BGRA8 (zstd compressed)
        let mut bgra_bytes = Vec::with_capacity(rgba_bytes.len());
        for &[r, g, b, a] in rgba_bytes.as_chunks::<4>().0 {
            bgra_bytes.extend_from_slice(&[b, g, r, a]);
        }
        let id = asset_id("payloads/bgra8.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                size.width,
                size.height,
                TextureShape::D2,
                PixelFormat::Bgra8,
                ColorSpace::Linear,
                Supercompression::Zstd,
                &[&bgra_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bgra8",
            id,
            RgbaImage {
                width: size.width,
                height: size.height,
                rgba: rgba_bytes,
            },
        ));

        // R8
        let mut r8_bytes = Vec::new();
        let mut r8_expected = Vec::new();
        for y in 0..size.height {
            for x in 0..size.width {
                let r = (17 + x * 29 + y * 13) as u8;
                r8_bytes.push(r);
                r8_expected.extend_from_slice(&[r, 0, 0, 255]);
            }
        }
        let id = asset_id("payloads/r8.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                size.width,
                size.height,
                TextureShape::D2,
                PixelFormat::R8,
                ColorSpace::Linear,
                Supercompression::None,
                &[&r8_bytes],
            ),
        );
        cases.push((
            "t_tex_01_r8",
            id,
            RgbaImage {
                width: size.width,
                height: size.height,
                rgba: r8_expected,
            },
        ));

        // Legacy 16-bit packed formats: R5G6B5, A1R5G5B5, A4R4G4B4
        for (name, packed) in [
            ("r5g6b5", Packed16::R5G6B5),
            ("a1r5g5b5", Packed16::A1R5G5B5),
            ("a4r4g4b4", Packed16::A4R4G4B4),
        ] {
            let mut raw = Vec::new();
            let mut expected = Vec::new();
            for i in 0..(size.width * size.height) {
                let word = ((i * 1877 + 0x1234) & 0xffff) as u16;
                raw.extend_from_slice(&word.to_le_bytes());
                expected.extend_from_slice(&expand_packed_pixel(packed, word));
            }
            let id = asset_id(&format!("payloads/{name}.ktx2"));
            assets.insert(
                id.clone(),
                build_ktx2(
                    size.width,
                    size.height,
                    TextureShape::D2,
                    PixelFormat::Packed16(packed),
                    ColorSpace::Linear,
                    Supercompression::Zstd,
                    &[&raw],
                ),
            );
            cases.push((
                name,
                id,
                RgbaImage {
                    width: size.width,
                    height: size.height,
                    rgba: expected,
                },
            ));
        }

        let mut cache = cache_from_map(&gpu, TextureCacheConfig::default(), assets);
        let exact = Tolerance {
            min_matching_percent: 100,
            max_channel_error: 0,
            max_mean_channel_error: 0,
        };
        for (name, id, expected) in cases {
            let handle = cache.load(id);
            pump_until_ready(&mut cache, &handle);
            let info = handle.info().unwrap();
            let actual = render_2d_quad(
                &gpu,
                RenderOptions::default(),
                size,
                &handle.view(),
                info.uv_scale,
                false,
            );
            assert_matches_with_tolerance(&format!("t_tex_01_{name}"), &expected, &actual, exact).unwrap();
        }
    });
}

#[test]
fn t_tex_01_render_bc1_through_bc5_and_bc7_payloads() {
    common::gpu_test("t_tex_01_render_bc1_through_bc5_and_bc7_payloads", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(8, 8);
        let mut assets = HashMap::new();
        let mut cases: Vec<(&str, AssetId, RgbaImage, bool)> = Vec::new();

        // BC1 RGB (4 distinct 4×4 blocks)
        let bc1_blocks = [
            bc1_solid_opaque(31, 0, 0),
            bc1_solid_opaque(0, 63, 0),
            bc1_solid_opaque(0, 0, 31),
            bc1_solid_opaque(20, 40, 12),
        ];
        let bc1_bytes: Vec<u8> = bc1_blocks.iter().flat_map(|(b, _)| *b).collect();
        let id = asset_id("bc/bc1_rgb.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc1Rgb,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc1_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc1_rgb",
            id,
            image_from_2x2_blocks(bc1_blocks.map(|(_, c)| c)),
            false,
        ));

        // BC1 RGBA (with punch-through alpha)
        let bc1a_blocks = [
            bc1_solid_opaque(31, 63, 0),
            bc1_solid_transparent(),
            bc1_solid_transparent(),
            bc1_solid_opaque(0, 63, 31),
        ];
        let bc1a_bytes: Vec<u8> = bc1a_blocks.iter().flat_map(|(b, _)| *b).collect();
        let id = asset_id("bc/bc1_rgba.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc1Rgba,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc1a_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc1_rgba",
            id,
            image_from_2x2_blocks(bc1a_blocks.map(|(_, c)| c)),
            false,
        ));

        // BC2 (explicit 4-bit alpha)
        let bc2_blocks = [
            bc2_solid(31, 0, 0, 15),
            bc2_solid(0, 63, 0, 10),
            bc2_solid(0, 0, 31, 5),
            bc2_solid(31, 63, 31, 0),
        ];
        let bc2_bytes: Vec<u8> = bc2_blocks.iter().flat_map(|(b, _)| *b).collect();
        let id = asset_id("bc/bc2.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc2,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc2_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc2",
            id,
            image_from_2x2_blocks(bc2_blocks.map(|(_, c)| c)),
            false,
        ));

        // BC3 (8-bit interpolated alpha)
        let bc3_blocks = [
            bc3_solid(28, 12, 4, 240),
            bc3_solid(4, 52, 8, 173),
            bc3_solid(8, 16, 28, 88),
            bc3_solid(16, 32, 16, 17),
        ];
        let bc3_bytes: Vec<u8> = bc3_blocks.iter().flat_map(|(b, _)| *b).collect();
        let id = asset_id("bc/bc3.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc3,
                ColorSpace::Linear,
                Supercompression::Zstd,
                &[&bc3_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc3",
            id,
            image_from_2x2_blocks(bc3_blocks.map(|(_, c)| c)),
            false,
        ));

        // BC4 UNORM
        let bc4u_vals = [0u8, 85, 170, 255];
        let bc4u_bytes: Vec<u8> = bc4u_vals.iter().flat_map(|&v| bc4_solid(v)).collect();
        let id = asset_id("bc/bc4_unorm.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc4Unorm,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc4u_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc4_unorm",
            id,
            image_from_2x2_blocks(bc4u_vals.map(|r| [r, 0, 0, 255])),
            false,
        ));

        // BC4 SNORM (mapped [-1, 1] -> [0, 1] in shader)
        let bc4s_vals: [i8; 4] = [-127, -64, 0, 127];
        let bc4s_bytes: Vec<u8> = bc4s_vals.iter().flat_map(|&v| bc4_solid(v as u8)).collect();
        let id = asset_id("bc/bc4_snorm.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc4Snorm,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc4s_bytes],
            ),
        );
        let snorm_to_u8 = |v: i8| (((f64::from(v) / 127.0) * 0.5 + 0.5) * 255.0).round() as u8;
        cases.push((
            "t_tex_01_bc4_snorm",
            id,
            image_from_2x2_blocks(bc4s_vals.map(|r| [snorm_to_u8(r), 128, 0, 255])),
            true,
        ));

        // BC5 UNORM
        let bc5u_vals: [(u8, u8); 4] = [(255, 0), (0, 255), (128, 64), (32, 224)];
        let bc5u_bytes: Vec<u8> = bc5u_vals
            .iter()
            .flat_map(|&(r, g)| [bc4_solid(r), bc4_solid(g)].concat())
            .collect();
        let id = asset_id("bc/bc5_unorm.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc5Unorm,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc5u_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc5_unorm",
            id,
            image_from_2x2_blocks(bc5u_vals.map(|(r, g)| [r, g, 0, 255])),
            false,
        ));

        // BC5 SNORM
        let bc5s_vals: [(i8, i8); 4] = [(-127, 127), (127, -127), (-64, 64), (0, 0)];
        let bc5s_bytes: Vec<u8> = bc5s_vals
            .iter()
            .flat_map(|&(r, g)| [bc4_solid(r as u8), bc4_solid(g as u8)].concat())
            .collect();
        let id = asset_id("bc/bc5_snorm.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc5Snorm,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc5s_bytes],
            ),
        );
        cases.push((
            "t_tex_01_bc5_snorm",
            id,
            image_from_2x2_blocks(bc5s_vals.map(|(r, g)| [snorm_to_u8(r), snorm_to_u8(g), 0, 255])),
            true,
        ));

        // BC7 (Mode 6 exact RGBA8 blocks)
        let bc7_colours: [[u8; 4]; 4] = [
            [220, 40, 80, 254],
            [41, 201, 91, 181],
            [20, 60, 240, 120],
            [255, 255, 127, 255],
        ];
        let bc7_bytes: Vec<u8> = bc7_colours.iter().flat_map(|&c| bc7_mode6_solid(c)).collect();
        let id = asset_id("bc/bc7.ktx2");
        assets.insert(
            id.clone(),
            build_ktx2(
                8,
                8,
                TextureShape::D2,
                PixelFormat::Bc7,
                ColorSpace::Linear,
                Supercompression::None,
                &[&bc7_bytes],
            ),
        );
        cases.push(("t_tex_01_bc7", id, image_from_2x2_blocks(bc7_colours), false));

        let mut cache = cache_from_map(&gpu, TextureCacheConfig::default(), assets);
        let tight = Tolerance {
            min_matching_percent: 100,
            max_channel_error: 1,
            max_mean_channel_error: 1,
        };
        for (name, id, expected, snorm_remap) in cases {
            let handle = cache.load(id);
            pump_until_ready(&mut cache, &handle);
            let info = handle.info().unwrap();
            let actual = render_2d_quad(
                &gpu,
                RenderOptions::default(),
                size,
                &handle.view(),
                info.uv_scale,
                snorm_remap,
            );
            assert_matches_with_tolerance(name, &expected, &actual, tight).unwrap();
        }
    });
}

#[test]
fn t_tex_01_render_basis_etc1s_and_uastc_fixtures() {
    common::gpu_test("t_tex_01_render_basis_etc1s_and_uastc_fixtures", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(7, 5);
        type BasisCase = (&'static str, &'static [u8], &'static [u8], Option<bool>);
        let cases: [BasisCase; 10] = [
            (
                "etc1s_rgb_1",
                FIXTURE_ETC1S_RGB_1,
                FIXTURE_ETC1S_RGB_1_REF,
                Some(false),
            ),
            (
                "etc1s_rgb_3",
                FIXTURE_ETC1S_RGB_3,
                FIXTURE_ETC1S_RGB_3_REF,
                Some(false),
            ),
            (
                "etc1s_rgba_1",
                FIXTURE_ETC1S_RGBA_1,
                FIXTURE_ETC1S_RGBA_1_REF,
                Some(true),
            ),
            (
                "etc1s_rgba_3",
                FIXTURE_ETC1S_RGBA_3,
                FIXTURE_ETC1S_RGBA_3_REF,
                Some(true),
            ),
            (
                "uastc_rgb_1",
                FIXTURE_UASTC_RGB_1,
                FIXTURE_UASTC_RGB_1_REF,
                Some(false),
            ),
            (
                "uastc_rgba_3",
                FIXTURE_UASTC_RGBA_3,
                FIXTURE_UASTC_RGBA_3_REF,
                Some(true),
            ),
            (
                "uastc_zstd",
                FIXTURE_UASTC_ZSTD,
                FIXTURE_UASTC_RGBA_3_REF,
                Some(true),
            ),
            ("basis_r", FIXTURE_BASIS_R, FIXTURE_BASIS_R_REF, None),
            ("basis_rg", FIXTURE_BASIS_RG, FIXTURE_BASIS_RG_REF, None),
            ("uastc_r", FIXTURE_UASTC_R, FIXTURE_UASTC_R_REF, None),
        ];

        let mut assets = HashMap::new();
        for (name, encoded, reference, _) in cases {
            assets.insert(asset_id(&format!("basis/{name}.ktx2")), encoded.to_vec());
            assets.insert(asset_id(&format!("basis/{name}_ref.ktx2")), reference.to_vec());
        }

        let mut cache = cache_from_map(&gpu, TextureCacheConfig::default(), assets);
        let exact = Tolerance {
            min_matching_percent: 100,
            max_channel_error: 0,
            max_mean_channel_error: 0,
        };

        for (name, _, _, colour_recipe_alpha) in cases {
            let encoded_handle = cache.load(asset_id(&format!("basis/{name}.ktx2")));
            let ref_handle = cache.load(asset_id(&format!("basis/{name}_ref.ktx2")));
            pump_until_ready(&mut cache, &encoded_handle);
            pump_until_ready(&mut cache, &ref_handle);

            let info = encoded_handle.info().unwrap();
            assert_eq!((info.width, info.height), (7, 5));
            assert_eq!((info.physical_width, info.physical_height), (8, 8));

            let actual = render_2d_quad(
                &gpu,
                RenderOptions::default(),
                size,
                &encoded_handle.view(),
                info.uv_scale,
                false,
            );
            let ref_info = ref_handle.info().unwrap();
            let expected_from_ref = render_2d_quad(
                &gpu,
                RenderOptions::default(),
                size,
                &ref_handle.view(),
                ref_info.uv_scale,
                false,
            );
            // Must match Khronos reference transcoded KTX2 identically on the GPU.
            assert_matches_with_tolerance(
                &format!("t_tex_01_{name}_vs_khronos"),
                &expected_from_ref,
                &actual,
                exact,
            )
            .unwrap();

            // For RGB/RGBA colour fixtures, also compare directly against the uncompressed synthetic
            // pixel recipe documented in docs/formats/texture.md. ETC1S -> BC1/BC3 quantizes each
            // 4×4 block to 4 palette levels (and 5-bit R/B endpoints), so the steep 17*(x+y) alpha
            // ramp has ~5/255 mean and ~17/255 peak codec error against the uncompressed input while
            // still matching Khronos's reference decode identically above.
            if let Some(has_alpha) = colour_recipe_alpha {
                let mut rgba = Vec::with_capacity((size.width * size.height * 4) as usize);
                for y in 0..size.height {
                    for x in 0..size.width {
                        let a = if has_alpha { (30 + 17 * (x + y)) as u8 } else { 255 };
                        rgba.extend_from_slice(&[(12 + 3 * x) as u8, (100 + 2 * y) as u8, 210, a]);
                    }
                }
                let recipe = RgbaImage {
                    width: size.width,
                    height: size.height,
                    rgba,
                };
                if name.starts_with("uastc") {
                    assert_matches(&format!("t_tex_01_{name}_vs_recipe"), &recipe, &actual).unwrap();
                } else {
                    let etc1s_tolerance = Tolerance {
                        min_matching_percent: 100,
                        max_channel_error: 20,
                        max_mean_channel_error: 6,
                    };
                    assert_matches_with_tolerance(
                        &format!("t_tex_01_{name}_vs_recipe"),
                        &recipe,
                        &actual,
                        etc1s_tolerance,
                    )
                    .unwrap();
                }
            }
        }
    });
}

#[test]
fn tex_001_cube_and_2d_array_views_sample_every_face_and_layer() {
    common::gpu_test(
        "tex_001_cube_and_2d_array_views_sample_every_face_and_layer",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let mut assets = HashMap::new();

            // Synthetic 4×4 RGBA8 cube map with 6 distinct face colours (+X, -X, +Y, -Y, +Z, -Z).
            let face_colours: [[u8; 4]; 6] = [
                [240, 20, 20, 255],
                [20, 240, 20, 255],
                [20, 20, 240, 255],
                [240, 240, 20, 255],
                [240, 20, 240, 255],
                [20, 240, 240, 255],
            ];
            let mut cube_bytes = Vec::new();
            for colour in face_colours {
                for _ in 0..16 {
                    cube_bytes.extend_from_slice(&colour);
                }
            }
            let cube_id = asset_id("shapes/cube.ktx2");
            assets.insert(
                cube_id.clone(),
                build_ktx2(
                    4,
                    4,
                    TextureShape::Cube,
                    PixelFormat::Rgba8,
                    ColorSpace::Linear,
                    Supercompression::None,
                    &[&cube_bytes],
                ),
            );
            let uastc_cube_id = asset_id("shapes/uastc_cube.ktx2");
            let uastc_cube_ref_id = asset_id("shapes/uastc_cube_ref.ktx2");
            assets.insert(uastc_cube_id.clone(), FIXTURE_UASTC_CUBE.to_vec());
            assets.insert(uastc_cube_ref_id.clone(), FIXTURE_UASTC_CUBE_REF.to_vec());

            // Synthetic 4×4 RGBA8 2D array with 3 distinct layer colours.
            let layer_colours: [[u8; 4]; 3] = [[200, 50, 30, 255], [30, 200, 50, 255], [50, 30, 200, 255]];
            let mut array_bytes = Vec::new();
            for colour in layer_colours {
                for _ in 0..16 {
                    array_bytes.extend_from_slice(&colour);
                }
            }
            let array_id = asset_id("shapes/array.ktx2");
            assets.insert(
                array_id.clone(),
                build_ktx2(
                    4,
                    4,
                    TextureShape::D2Array { layers: 3 },
                    PixelFormat::Rgba8,
                    ColorSpace::Linear,
                    Supercompression::None,
                    &[&array_bytes],
                ),
            );
            let basis_array_id = asset_id("shapes/basis_array.ktx2");
            let basis_array_ref_id = asset_id("shapes/basis_array_ref.ktx2");
            assets.insert(basis_array_id.clone(), FIXTURE_BASIS_ARRAY.to_vec());
            assets.insert(basis_array_ref_id.clone(), FIXTURE_BASIS_ARRAY_REF.to_vec());

            let mut cache = cache_from_map(&gpu, TextureCacheConfig::default(), assets);
            let cube = cache.load_with_kind(cube_id, TextureViewKind::Cube);
            let uastc_cube = cache.load_with_kind(uastc_cube_id, TextureViewKind::Cube);
            let uastc_cube_ref = cache.load_with_kind(uastc_cube_ref_id, TextureViewKind::Cube);
            let array = cache.load_with_kind(array_id, TextureViewKind::D2Array);
            let basis_array = cache.load_with_kind(basis_array_id, TextureViewKind::D2Array);
            let basis_array_ref = cache.load_with_kind(basis_array_ref_id, TextureViewKind::D2Array);

            // Helper: render a 6×1 strip sampling the 6 cube faces along cardinal axes.
            let render_cube = |view: &wgpu::TextureView| -> RgbaImage {
                let size = PixelSize::new(6, 1);
                let mut target = OffscreenTarget::with_device(&gpu, size, RenderOptions::default()).unwrap();
                let device = gpu.device();
                let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("cube sample"),
                    source: wgpu::ShaderSource::Wgsl(
                        r"
                @group(0) @binding(0) var tex: texture_cube<f32>;
                @group(0) @binding(1) var samp: sampler;

                @vertex
                fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                    let pos = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
                    return vec4f(pos[i], 0, 1);
                }

                @fragment
                fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
                    let dirs = array(
                        vec3f( 1,  0,  0),
                        vec3f(-1,  0,  0),
                        vec3f( 0,  1,  0),
                        vec3f( 0, -1,  0),
                        vec3f( 0,  0,  1),
                        vec3f( 0,  0, -1),
                    );
                    let idx = min(u32(p.x), 5u);
                    return textureSampleLevel(tex, samp, dirs[idx], 0.0);
                }
                "
                        .into(),
                    ),
                });
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("cube pipeline"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs"),
                        targets: &[Some(ColourPipeline::Gamma.scene_format().into())],
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("cube bg"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                    ],
                });
                target
                    .render(Color::BLACK, |pass| {
                        pass.set_pipeline(&pipeline);
                        pass.set_bind_group(0, &bg, &[]);
                        pass.draw(0..3, 0..1);
                    })
                    .unwrap();
                target.read_back().unwrap()
            };

            // Helper: render an N×1 strip sampling layer x of a 2D array texture.
            let render_array = |view: &wgpu::TextureView, layers: u32| -> RgbaImage {
                let size = PixelSize::new(layers, 1);
                let mut target = OffscreenTarget::with_device(&gpu, size, RenderOptions::default()).unwrap();
                let device = gpu.device();
                let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("array sample"),
                    source: wgpu::ShaderSource::Wgsl(
                        r"
                @group(0) @binding(0) var tex: texture_2d_array<f32>;
                @group(0) @binding(1) var samp: sampler;

                @vertex
                fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                    let pos = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
                    return vec4f(pos[i], 0, 1);
                }

                @fragment
                fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
                    return textureSampleLevel(tex, samp, vec2f(0.25, 0.25), i32(p.x), 0.0);
                }
                "
                        .into(),
                    ),
                });
                let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("array pipeline"),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs"),
                        targets: &[Some(ColourPipeline::Gamma.scene_format().into())],
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
                let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("array bg"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                    ],
                });
                target
                    .render(Color::BLACK, |pass| {
                        pass.set_pipeline(&pipeline);
                        pass.set_bind_group(0, &bg, &[]);
                        pass.draw(0..3, 0..1);
                    })
                    .unwrap();
                target.read_back().unwrap()
            };

            // Placeholders before loading must already be bindable with Cube and D2Array shaders.
            let _ = render_cube(&cube.view());
            let _ = render_array(&array.view(), 3);

            pump_until_ready(&mut cache, &cube);
            pump_until_ready(&mut cache, &uastc_cube);
            pump_until_ready(&mut cache, &uastc_cube_ref);
            pump_until_ready(&mut cache, &array);
            pump_until_ready(&mut cache, &basis_array);
            pump_until_ready(&mut cache, &basis_array_ref);

            assert_eq!(
                cube.info().unwrap().view_dimension,
                wgpu::TextureViewDimension::Cube
            );
            assert_eq!(
                uastc_cube.info().unwrap().view_dimension,
                wgpu::TextureViewDimension::Cube
            );
            assert_eq!(
                array.info().unwrap().view_dimension,
                wgpu::TextureViewDimension::D2Array
            );
            assert_eq!(
                basis_array.info().unwrap().view_dimension,
                wgpu::TextureViewDimension::D2Array
            );

            let exact = Tolerance {
                min_matching_percent: 100,
                max_channel_error: 0,
                max_mean_channel_error: 0,
            };
            let expected_cube = RgbaImage {
                width: 6,
                height: 1,
                rgba: face_colours.into_iter().flatten().collect(),
            };
            assert_matches_with_tolerance(
                "tex_001_synthetic_cube",
                &expected_cube,
                &render_cube(&cube.view()),
                exact,
            )
            .unwrap();
            assert_matches_with_tolerance(
                "tex_001_uastc_cube_vs_ref",
                &render_cube(&uastc_cube_ref.view()),
                &render_cube(&uastc_cube.view()),
                exact,
            )
            .unwrap();

            let expected_array = RgbaImage {
                width: 3,
                height: 1,
                rgba: layer_colours.into_iter().flatten().collect(),
            };
            assert_matches_with_tolerance(
                "tex_001_synthetic_array",
                &expected_array,
                &render_array(&array.view(), 3),
                exact,
            )
            .unwrap();
            let basis_layers = basis_array.info().unwrap().array_layers;
            assert_matches_with_tolerance(
                "tex_001_basis_array_vs_ref",
                &render_array(&basis_array_ref.view(), basis_layers),
                &render_array(&basis_array.view(), basis_layers),
                exact,
            )
            .unwrap();
        },
    );
}

#[test]
fn tex_004_srgb_and_linear_colour_pipeline_sampling() {
    common::gpu_test("tex_004_srgb_and_linear_colour_pipeline_sampling", || {
        let gpu = GpuDevice::headless().unwrap();
        let texel = [128u8, 128, 128, 255];
        let srgb_ktx2 = build_ktx2(
            1,
            1,
            TextureShape::D2,
            PixelFormat::Rgba8,
            ColorSpace::Srgb,
            Supercompression::None,
            &[&texel],
        );
        let linear_ktx2 = build_ktx2(
            1,
            1,
            TextureShape::D2,
            PixelFormat::Rgba8,
            ColorSpace::Linear,
            Supercompression::None,
            &[&texel],
        );

        for color_pipeline in [ColourPipeline::Gamma, ColourPipeline::Linear] {
            let mut assets = HashMap::new();
            let srgb_id = asset_id("colour/srgb.ktx2");
            let linear_id = asset_id("colour/linear.ktx2");
            assets.insert(srgb_id.clone(), srgb_ktx2.clone());
            assets.insert(linear_id.clone(), linear_ktx2.clone());
            let mut cache = cache_from_map(
                &gpu,
                TextureCacheConfig {
                    color_pipeline,
                    ..Default::default()
                },
                assets,
            );
            let srgb = cache.load(srgb_id);
            let linear = cache.load(linear_id);
            pump_until_ready(&mut cache, &srgb);
            pump_until_ready(&mut cache, &linear);

            let expected_srgb_fmt = match color_pipeline {
                ColourPipeline::Gamma => wgpu::TextureFormat::Rgba8Unorm,
                ColourPipeline::Linear => wgpu::TextureFormat::Rgba8UnormSrgb,
            };
            assert_eq!(srgb.info().unwrap().gpu_format, expected_srgb_fmt);
            assert_eq!(linear.info().unwrap().gpu_format, wgpu::TextureFormat::Rgba8Unorm);

            let options = RenderOptions {
                color_pipeline,
                ..Default::default()
            };
            let rendered = render_2d_quad(
                &gpu,
                options,
                PixelSize::new(4, 4),
                &srgb.view(),
                [1.0, 1.0],
                false,
            );
            let expected = RgbaImage {
                width: 4,
                height: 4,
                rgba: texel.repeat(16),
            };
            assert_matches_with_tolerance(
                &format!("tex_004_srgb_{color_pipeline:?}"),
                &expected,
                &rendered,
                Tolerance {
                    min_matching_percent: 100,
                    max_channel_error: 1,
                    max_mean_channel_error: 1,
                },
            )
            .unwrap();
        }
    });
}

// Lives in this binary, not texture_streaming, because its error logs would race with that
// binary's scoped tracing subscriber over tracing's global callsite interest cache.
#[test]
fn tex_014_panicking_loader_and_stalled_worker_fail_instead_of_hanging() {
    common::gpu_test(
        "tex_014_panicking_loader_and_stalled_worker_fail_instead_of_hanging",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let release = Arc::new(AtomicBool::new(false));
            let gate = release.clone();
            let good = write(&WriteTexture {
                info: TextureInfo {
                    width: 4,
                    height: 4,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Srgb,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Metadata::default(),
                },
                supercompression: Supercompression::None,
                levels: &[&[10, 20, 30, 255].repeat(16)],
                global_data: &[],
            })
            .unwrap();
            let mut cache = TextureCache::new(
                gpu,
                TextureCacheConfig {
                    worker_threads: 1,
                    ..Default::default()
                },
                move |id| match id.as_str() {
                    "stall/panics.ktx2" => panic!("synthetic loader panic"),
                    "stall/gated.ktx2" => {
                        while !gate.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Ok(good.clone())
                    }
                    _ => Err("missing"),
                },
            )
            .unwrap();

            // A panicking loader reports a failure; the worker survives for the next job.
            let panics = cache.load("stall/panics.ktx2".parse::<AssetId>().unwrap());
            cache.finish_pending(Duration::from_secs(30)).unwrap();
            assert_eq!(panics.state(), LoadState::Failed);

            // A stalled worker turns into a timeout error instead of an endless wait.
            let gated = cache.load("stall/gated.ktx2".parse::<AssetId>().unwrap());
            let error = cache.finish_pending(Duration::from_millis(50)).unwrap_err();
            assert!(error.to_string().contains("did not finish within"), "{error}");
            assert_eq!(gated.state(), LoadState::Loading);

            release.store(true, Ordering::Release);
            cache.finish_pending(Duration::from_secs(30)).unwrap();
            assert!(gated.is_ready());
            assert!(!cache.has_pending_work());
            assert!(!cache.wait_for_worker(Duration::ZERO).unwrap());
        },
    );
}
