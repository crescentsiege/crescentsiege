#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cs_formats::texture::{
    ColorSpace, Metadata, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture,
    write,
};
use cs_platform::config::{LoadOptions, Registry};
use cs_platform::window::PixelSize;
use cs_render::resources::AssetId;
use cs_render::settings::{Quality, RenderSettings, config_keys};
use cs_render::testing::{Tolerance, assert_matches, assert_matches_with_tolerance};
use cs_render::texture::{DEFAULT_PLACEHOLDER_RGBA, TextureGroup, TextureGroups, TextureQualities};
use cs_render::wgpu;
use cs_render::{
    Color, ColourPipeline, GpuDevice, LoadState, OffscreenTarget, RenderOptions, RgbaImage, TextureAsset,
    TextureCache, TextureCacheConfig, TextureHandle, TextureSequenceHandle,
};

fn asset_id(s: &str) -> AssetId {
    s.parse().unwrap()
}

fn solid_rgba_ktx2(width: u32, height: u32, rgba: [u8; 4], average_rgba: Option<[u8; 4]>) -> Vec<u8> {
    let pixels = rgba.repeat((width * height) as usize);
    write(&WriteTexture {
        info: TextureInfo {
            width,
            height,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Srgb,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata {
                average_rgba,
                ..Metadata::default()
            },
        },
        supercompression: Supercompression::None,
        levels: &[&pixels],
        global_data: &[],
    })
    .unwrap()
}

fn solid_image(size: PixelSize, rgba: [u8; 4]) -> RgbaImage {
    RgbaImage {
        width: size.width,
        height: size.height,
        rgba: rgba.repeat((size.width * size.height) as usize),
    }
}

fn render_view(gpu: &GpuDevice, size: PixelSize, view: &wgpu::TextureView) -> RgbaImage {
    let mut target = OffscreenTarget::with_device(gpu, size, RenderOptions::default()).unwrap();
    let device = gpu.device();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("streaming quad"),
        source: wgpu::ShaderSource::Wgsl(
            r"
            @group(0) @binding(0) var tex: texture_2d<f32>;
            @group(0) @binding(1) var samp: sampler;

            struct VsOut {
                @builtin(position) pos: vec4f,
                @location(0) uv: vec2f,
            }

            @vertex
            fn vs(@builtin(vertex_index) i: u32) -> VsOut {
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
                out.uv = uv[i];
                return out;
            }

            @fragment
            fn fs(in: VsOut) -> @location(0) vec4f {
                return textureSampleLevel(tex, samp, in.uv, 0.0);
            }
            "
            .into(),
        ),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("streaming pipeline"),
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
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("streaming bg"),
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
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..6, 0..1);
        })
        .unwrap();
    target.read_back().unwrap()
}

const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Sleeps until the cache has work for the next frame (a worker result or queued uploads),
/// without spinning. Fails if the deadline passes or nothing is left that could finish `what`.
fn wait_for_progress(cache: &mut TextureCache, deadline: Instant, what: &str) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let progress = cache
        .wait_for_worker(remaining)
        .unwrap_or_else(|error| panic!("timed out loading {what}: {error}"));
    assert!(
        progress,
        "{what} is still loading but the cache has no pending work"
    );
}

fn pump_handle(cache: &mut TextureCache, handle: &TextureHandle) {
    let deadline = Instant::now() + LOAD_TIMEOUT;
    while handle.state() == LoadState::Loading {
        assert!(Instant::now() < deadline, "timed out loading {}", handle.id());
        cache.upload_frame().unwrap();
        if handle.state() == LoadState::Loading {
            wait_for_progress(cache, deadline, handle.id().as_str());
        }
    }
}

fn pump_sequence(cache: &mut TextureCache, seq: &TextureSequenceHandle) {
    let deadline = Instant::now() + LOAD_TIMEOUT;
    while seq.state() == LoadState::Loading {
        assert!(
            Instant::now() < deadline,
            "timed out loading sequence {}",
            seq.id()
        );
        cache.upload_frame().unwrap();
        if seq.state() == LoadState::Loading {
            wait_for_progress(cache, deadline, seq.id().as_str());
        }
    }
}

fn settings_with_quality(quality_str: &str) -> RenderSettings {
    let registry = Registry::<cs_platform::config::Player>::new(config_keys()).unwrap();
    let arg = format!("render.texture_quality={quality_str}");
    let config = registry
        .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[OsStr::new(&arg)])
        .unwrap();
    RenderSettings::from_config(&config).unwrap()
}

#[test]
fn t_tex_03_quality_levels_select_expected_gpu_top_level_size() {
    common::gpu_test(
        "t_tex_03_quality_levels_select_expected_gpu_top_level_size",
        || {
            let gpu = GpuDevice::headless().unwrap();

            // Multi-mip 16×8 RGBA8 (5 mips: 16×8, 8×4, 4×2, 2×1, 1×1) with distinct colour per mip and lowq_skip = 2.
            let mip_colours: [[u8; 4]; 5] = [
                [240, 30, 30, 255],
                [30, 240, 30, 255],
                [30, 30, 240, 255],
                [240, 240, 30, 255],
                [240, 30, 240, 255],
            ];
            let mip_data: Vec<Vec<u8>> = (0..5u32)
                .map(|mip| {
                    let w = (16 >> mip).max(1);
                    let h = (8 >> mip).max(1);
                    mip_colours[mip as usize].repeat((w * h) as usize)
                })
                .collect();
            let mip_slices: Vec<&[u8]> = mip_data.iter().map(Vec::as_slice).collect();
            let multi_mip = write(&WriteTexture {
                info: TextureInfo {
                    width: 16,
                    height: 8,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Linear,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Metadata {
                        lowq_skip: Some(2),
                        ..Metadata::default()
                    },
                },
                supercompression: Supercompression::None,
                levels: &mip_slices,
                global_data: &[],
            })
            .unwrap();

            // Base-only texture (no mips) must stay unchanged at all quality levels (TEX-012).
            let base_only = solid_rgba_ktx2(12, 6, [10, 200, 150, 255], None);

            // Multi-mip BC1 12×12 (4 mips: 12×12, 6×6, 3×3, 1×1; default lowq_skip = 1).
            // Medium/Low drop to 6×6 (logical), which rounds up to physical 8×8 on the GPU.
            let bc_mips: Vec<Vec<u8>> = (0..4u32)
                .map(|mip| {
                    let w = (12u32 >> mip).max(1);
                    let h = (12u32 >> mip).max(1);
                    vec![0xAA; (w.div_ceil(4) * h.div_ceil(4) * 8) as usize]
                })
                .collect();
            let bc_slices: Vec<&[u8]> = bc_mips.iter().map(Vec::as_slice).collect();
            let bc_multi = write(&WriteTexture {
                info: TextureInfo {
                    width: 12,
                    height: 12,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Bc1Rgb),
                    color_space: ColorSpace::Linear,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Metadata::default(),
                },
                supercompression: Supercompression::None,
                levels: &bc_slices,
                global_data: &[],
            })
            .unwrap();

            for (quality_str, expected_quality, expected_size, expected_mips, expected_colour, expected_bc) in [
                (
                    "high",
                    Quality::High,
                    (16u32, 8u32),
                    5u32,
                    mip_colours[0],
                    ((12u32, 12u32), (12u32, 12u32), 4u32),
                ),
                (
                    "medium",
                    Quality::Medium,
                    (8, 4),
                    4,
                    mip_colours[1],
                    ((6, 6), (8, 8), 3),
                ),
                (
                    "low",
                    Quality::Low,
                    (4, 2),
                    3,
                    mip_colours[2],
                    ((6, 6), (8, 8), 3),
                ),
            ] {
                let settings = settings_with_quality(quality_str);
                assert_eq!(settings.texture_quality, expected_quality);
                let config = TextureCacheConfig::from_settings(&settings, ColourPipeline::Gamma);
                let mut assets = HashMap::new();
                assets.insert(asset_id("q/multi.ktx2"), multi_mip.clone());
                assets.insert(asset_id("q/base.ktx2"), base_only.clone());
                assets.insert(asset_id("q/bc.ktx2"), bc_multi.clone());
                let assets = Arc::new(assets);
                let mut cache = TextureCache::new(gpu.clone(), config, move |id| {
                    assets.get(id).cloned().ok_or("missing")
                })
                .unwrap();

                let h_multi = cache.load(asset_id("q/multi.ktx2"));
                let h_base = cache.load(asset_id("q/base.ktx2"));
                let h_bc = cache.load(asset_id("q/bc.ktx2"));
                pump_handle(&mut cache, &h_multi);
                pump_handle(&mut cache, &h_base);
                pump_handle(&mut cache, &h_bc);

                // Check multi-mip RGBA8 GPU texture top level size & rendered colour.
                let info = h_multi.info().unwrap();
                let tex = h_multi.texture().unwrap();
                assert_eq!((info.width, info.height), expected_size);
                assert_eq!((tex.width(), tex.height()), expected_size);
                assert_eq!(tex.mip_level_count(), expected_mips);
                let rendered = render_view(&gpu, PixelSize::new(8, 8), &h_multi.view());
                assert_matches(
                    &format!("t_tex_03_quality_{quality_str}"),
                    &solid_image(PixelSize::new(8, 8), expected_colour),
                    &rendered,
                )
                .unwrap();

                // Check base-only texture stayed 12×6.
                let base_tex = h_base.texture().unwrap();
                assert_eq!((base_tex.width(), base_tex.height()), (12, 6));
                assert_eq!(base_tex.mip_level_count(), 1);

                // Check BC1 non-multiple-of-4 mip drop size.
                let bc_info = h_bc.info().unwrap();
                let bc_tex = h_bc.texture().unwrap();
                assert_eq!((bc_info.width, bc_info.height), expected_bc.0);
                assert_eq!((bc_tex.width(), bc_tex.height()), expected_bc.1);
                assert_eq!(bc_tex.mip_level_count(), expected_bc.2);
            }
        },
    );
}

#[test]
fn tex_014_slow_loader_shows_placeholder_then_real_texture_within_budget() {
    common::gpu_test(
        "tex_014_slow_loader_shows_placeholder_then_real_texture_within_budget",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let real_colour = [40, 210, 90, 255];
            let avg_colour = [220, 40, 80, 255];
            let size = PixelSize::new(8, 8);

            // 64×64 RGBA8 = 16,384 bytes; frame budget = 4,096 bytes => spans multiple frames.
            let big_ktx2 = solid_rgba_ktx2(64, 64, real_colour, Some(avg_colour));
            let other_ktx2 = solid_rgba_ktx2(64, 64, [30, 60, 230, 255], None);
            let release = Arc::new(AtomicBool::new(false));
            let release_worker = release.clone();
            let big_bytes = Arc::new(big_ktx2);
            let other_bytes = Arc::new(other_ktx2);

            let budget = 4096usize;
            let config = TextureCacheConfig {
                upload_budget: budget,
                worker_threads: 2,
                ..Default::default()
            };
            let mut cache = TextureCache::new(gpu.clone(), config, move |id| {
                if id.as_str() == "slow/hero.ktx2" {
                    // Sleep while gate is closed so initial frames are guaranteed to observe the placeholder.
                    std::thread::sleep(Duration::from_millis(40));
                    while !release_worker.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Ok(big_bytes.as_ref().clone())
                } else if id.as_str() == "slow/second.ktx2" {
                    Ok(other_bytes.as_ref().clone())
                } else {
                    Err("unknown asset")
                }
            })
            .unwrap();

            let hero = cache.load(asset_id("slow/hero.ktx2"));

            // First two frames while worker is sleeping: must render default mid-grey placeholder.
            for frame in 0..2 {
                let uploaded = cache.upload_frame().unwrap();
                assert!(uploaded <= budget);
                assert_eq!(hero.state(), LoadState::Loading);
                let img = render_view(&gpu, size, &hero.view());
                assert_matches(
                    &format!("tex_014_midgrey_frame_{frame}"),
                    &solid_image(size, DEFAULT_PLACEHOLDER_RGBA),
                    &img,
                )
                .unwrap();
            }

            // Release the slow loader and also queue a second large texture to contend for the budget.
            release.store(true, Ordering::Release);
            let second = cache.load(asset_id("slow/second.ktx2"));

            let mut saw_average_placeholder = false;
            let mut upload_frames = 0usize;
            let deadline = Instant::now() + LOAD_TIMEOUT;
            while !hero.is_ready() || !second.is_ready() {
                assert!(Instant::now() < deadline, "timed out streaming within budget");
                let uploaded = cache.upload_frame().unwrap();
                assert!(
                    uploaded <= budget,
                    "frame upload {uploaded} exceeded budget {budget}"
                );
                if uploaded > 0 {
                    upload_frames += 1;
                }
                if !hero.is_ready() && uploaded > 0 {
                    let img = render_view(&gpu, size, &hero.view());
                    if img.rgba[0..4] == avg_colour {
                        saw_average_placeholder = true;
                        assert_matches(
                            "tex_014_average_rgba_placeholder",
                            &solid_image(size, avg_colour),
                            &img,
                        )
                        .unwrap();
                    }
                }
                if !hero.is_ready() || !second.is_ready() {
                    wait_for_progress(&mut cache, deadline, "the streamed textures");
                }
            }

            assert!(
                upload_frames >= 8,
                "two 16 KiB textures with a 4 KiB budget must take at least 8 frames, took {upload_frames}"
            );
            assert!(
                saw_average_placeholder,
                "expected cs.average_rgba placeholder colour to be visible during multi-frame upload"
            );

            // Once uploaded, real textures are visible.
            assert_matches(
                "tex_014_hero_real",
                &solid_image(size, real_colour),
                &render_view(&gpu, size, &hero.view()),
            )
            .unwrap();
            assert_matches(
                "tex_014_second_real",
                &solid_image(size, [30, 60, 230, 255]),
                &render_view(&gpu, size, &second.view()),
            )
            .unwrap();
        },
    );
}

#[test]
fn t_tex_04_texture_sequence_samples_correct_frame_at_time() {
    common::gpu_test("t_tex_04_texture_sequence_samples_correct_frame_at_time", || {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(8, 8);
        let red = [230, 25, 25, 255];
        let green = [25, 230, 25, 255];
        let blue = [25, 25, 230, 255];

        let mut assets = HashMap::new();
        assets.insert(asset_id("water/a.ktx2"), solid_rgba_ktx2(4, 4, red, None));
        assets.insert(asset_id("water/b.ktx2"), solid_rgba_ktx2(4, 4, green, None));
        assets.insert(asset_id("water/c.ktx2"), solid_rgba_ktx2(4, 4, blue, None));
        for mode in ["loop", "once", "ping-pong"] {
            let toml = format!(
                "frames = [\"water/a.ktx2\", \"water/b.ktx2\", \"water/c.ktx2\"]\nframe_rate = 2\nloop_mode = \"{mode}\"\n"
            );
            assets.insert(asset_id(&format!("water/{mode}.cstexseq")), toml.into_bytes());
        }
        let assets = Arc::new(assets);
        let mut cache = TextureCache::new(gpu.clone(), TextureCacheConfig::default(), move |id| {
            assets.get(id).cloned().ok_or("missing")
        })
        .unwrap();

        let seq_loop = cache.load_sequence(asset_id("water/loop.cstexseq"));
        let seq_once = cache.load_sequence(asset_id("water/once.cstexseq"));
        let seq_ping = cache.load_sequence(asset_id("water/ping-pong.cstexseq"));
        pump_sequence(&mut cache, &seq_loop);
        pump_sequence(&mut cache, &seq_once);
        pump_sequence(&mut cache, &seq_ping);
        assert!(seq_loop.is_ready());
        assert!(seq_once.is_ready());
        assert!(seq_ping.is_ready());

        // Three frames shared across all three sequences (REN-003).
        assert_eq!(cache.live_gpu_textures(), 3);

        let exact = Tolerance {
            min_matching_percent: 100,
            max_channel_error: 0,
            max_mean_channel_error: 0,
        };

        // At t = 0.0, 0.6, 1.2 s (2 fps => 0.5 s per frame): frames 0 (red), 1 (green), 2 (blue).
        for (mode_name, seq, t_after) in [
            ("loop", &seq_loop, [(1.6, red), (2.1, green)]),
            ("once", &seq_once, [(1.6, blue), (2.1, blue)]),
            ("ping_pong", &seq_ping, [(1.6, green), (2.1, red)]),
        ] {
            for (t, expected) in [(0.0, red), (0.6, green), (1.2, blue)].into_iter().chain(t_after) {
                let rendered = render_view(&gpu, size, &seq.view_at(t));
                let label = format!("t_tex_04_{mode_name}_{}", (t * 10.0) as u32);
                assert_matches_with_tolerance(&label, &solid_image(size, expected), &rendered, exact)
                    .unwrap();
            }
        }

        // Also verify unified TextureAsset::load_asset routes `.cstexseq` and `.ktx2` cleanly (TEX-020).
        let asset_seq = cache.load_asset(asset_id("water/loop.cstexseq"));
        assert!(matches!(asset_seq, TextureAsset::Sequence(_)));
        assert_matches_with_tolerance(
            "t_tex_04_unified_asset",
            &solid_image(size, green),
            &render_view(&gpu, size, &asset_seq.view_at(0.6)),
            exact,
        )
        .unwrap();
    });
}

#[test]
fn ren_003_sharing_by_asset_id_and_freeing_on_last_release() {
    common::gpu_test("ren_003_sharing_by_asset_id_and_freeing_on_last_release", || {
        let gpu = GpuDevice::headless().unwrap();
        let tex_bytes = Arc::new(solid_rgba_ktx2(16, 16, [100, 150, 200, 255], None));
        let seq_bytes = Arc::new(
            b"frames = [\"shared/a.ktx2\", \"shared/a.ktx2\"]\nframe_rate = 2\nloop_mode = \"loop\"\n"
                .to_vec(),
        );
        let load_calls = Arc::new(AtomicUsize::new(0));
        let calls_worker = load_calls.clone();
        let tex_worker = tex_bytes.clone();
        let seq_worker = seq_bytes.clone();

        let mut cache = TextureCache::new(
            gpu.clone(),
            TextureCacheConfig {
                upload_budget: 512,
                ..Default::default()
            },
            move |id| {
                calls_worker.fetch_add(1, Ordering::AcqRel);
                match id.as_str() {
                    "shared/a.ktx2" | "shared/aborted.ktx2" => Ok(tex_worker.as_ref().clone()),
                    "shared/s.cstexseq" => Ok(seq_worker.as_ref().clone()),
                    _ => Err("missing"),
                }
            },
        )
        .unwrap();

        let id = asset_id("shared/a.ktx2");
        let h1 = cache.load(id.clone());
        let h2 = cache.load(id.clone());
        assert!(h1.shares_resource(&h2));
        pump_handle(&mut cache, &h1);
        assert!(h2.is_ready());
        assert_eq!(load_calls.load(Ordering::Acquire), 1);
        assert_eq!(cache.live_gpu_textures(), 1);
        assert!(cache.is_cached(&id));

        // Dropping one handle keeps the shared GPU texture alive.
        drop(h1);
        assert_eq!(cache.live_gpu_textures(), 1);
        assert!(cache.is_cached(&id));

        // Dropping the last handle immediately frees the GPU texture.
        drop(h2);
        assert_eq!(cache.live_gpu_textures(), 0);
        assert!(!cache.is_cached(&id));
        cache.prune();

        // Reloading after release creates a fresh GPU texture.
        let h3 = cache.load(id.clone());
        pump_handle(&mut cache, &h3);
        assert_eq!(load_calls.load(Ordering::Acquire), 2);
        assert_eq!(cache.live_gpu_textures(), 1);
        drop(h3);
        assert_eq!(cache.live_gpu_textures(), 0);

        // Dropping a sequence releases all frame handles it owned.
        let seq_id = asset_id("shared/s.cstexseq");
        let seq = cache.load_sequence(seq_id.clone());
        pump_sequence(&mut cache, &seq);
        assert_eq!(cache.live_gpu_textures(), 1);
        assert!(cache.is_sequence_cached(&seq_id));
        drop(seq);
        assert_eq!(cache.live_gpu_textures(), 0);
        assert!(!cache.is_sequence_cached(&seq_id));
        assert!(!cache.is_cached(&id));

        // Dropping the last handle mid-upload frees the in-progress GPU texture immediately.
        let aborted = cache.load(asset_id("shared/aborted.ktx2"));
        let deadline = Instant::now() + LOAD_TIMEOUT;
        while cache.live_gpu_textures() == 0 {
            assert!(Instant::now() < deadline, "timed out starting the aborted upload");
            cache.upload_frame().unwrap();
            if cache.live_gpu_textures() == 0 {
                wait_for_progress(&mut cache, deadline, "shared/aborted.ktx2");
            }
        }
        assert!(!aborted.is_ready());
        drop(aborted);
        assert_eq!(cache.live_gpu_textures(), 0);
        cache.finish_pending(LOAD_TIMEOUT).unwrap();
        assert!(!cache.has_pending_work());
        assert_eq!(cache.live_gpu_textures(), 0);
    });
}

/// ENG-046: a texture whose last handle is dropped while its load is still queued is never read or prepared; the
/// loads around it go on.
#[test]
fn eng_046_a_texture_dropped_while_queued_is_never_read() {
    common::gpu_test("eng_046_a_texture_dropped_while_queued_is_never_read", || {
        let gpu = GpuDevice::headless().unwrap();
        let bytes = solid_rgba_ktx2(4, 4, [10, 20, 30, 255], None);
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let read = Arc::new(Mutex::new(Vec::new()));
        let reads = Arc::clone(&read);
        let mut cache = TextureCache::new(
            gpu.clone(),
            TextureCacheConfig {
                worker_threads: 1,
                ..Default::default()
            },
            move |id| {
                if id.as_str() == "cancel/held.ktx2" {
                    // Holds the one worker until the test has dropped the queued texture's handle.
                    if gate.lock().unwrap().recv().is_err() {
                        return Err("gate closed");
                    }
                }
                reads.lock().unwrap().push(id.as_str().to_owned());
                Ok::<_, &str>(bytes.clone())
            },
        )
        .unwrap();
        let held = cache.load(asset_id("cancel/held.ktx2"));
        let dropped = cache.load(asset_id("cancel/dropped.ktx2"));
        let after = cache.load(asset_id("cancel/after.ktx2"));
        drop(dropped);
        open.send(()).unwrap();
        pump_handle(&mut cache, &held);
        pump_handle(&mut cache, &after);
        assert!(held.is_ready() && after.is_ready());
        assert_eq!(*read.lock().unwrap(), ["cancel/held.ktx2", "cancel/after.ktx2"]);
        assert!(!cache.is_cached(&asset_id("cancel/dropped.ktx2")));
    });
}

/// ENG-077: a recording names every texture and sequence requested while it runs, shared entries included, so
/// zone entry can hand the loading screen the textures it asked for.
#[test]
fn eng_077_recording_names_every_texture_requested_while_it_runs() {
    common::gpu_test(
        "eng_077_recording_names_every_texture_requested_while_it_runs",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let bytes = solid_rgba_ktx2(4, 4, [10, 20, 30, 255], None);
            let mut cache = TextureCache::new(gpu, TextureCacheConfig::default(), move |_: &AssetId| {
                Ok::<_, &str>(bytes.clone())
            })
            .unwrap();
            let before = cache.load(asset_id("record/before.ktx2"));
            assert!(cache.finish_recording().is_empty());
            cache.start_recording();
            let _first = cache.load(asset_id("record/first.ktx2"));
            let _sequence = cache.load_sequence(asset_id("record/frames.cstexseq"));
            let _shared = cache.load_asset(asset_id("record/before.ktx2"));
            let recorded = cache.finish_recording();
            let _after = cache.load(asset_id("record/after.ktx2"));
            let ids: Vec<_> = recorded.iter().map(|asset| asset.id().as_str()).collect();
            assert_eq!(
                ids,
                [
                    "record/first.ktx2",
                    "record/frames.cstexseq",
                    "record/before.ktx2"
                ]
            );
            assert!(matches!(recorded[1], TextureAsset::Sequence(_)));
            let TextureAsset::Static(shared) = &recorded[2] else {
                panic!("a shared still texture is recorded as one");
            };
            assert!(shared.shares_resource(&before));
            assert!(cache.finish_recording().is_empty());
        },
    );
}

struct CountingSubscriber {
    errors: Arc<Mutex<Vec<String>>>,
}

impl tracing::Subscriber for CountingSubscriber {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::ERROR
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() == tracing::Level::ERROR {
            struct Collector(String);
            impl tracing::field::Visit for Collector {
                fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                    if field.name() == "asset_id" {
                        self.0 = format!("{value:?}");
                    }
                }

                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    if field.name() == "asset_id" {
                        self.0 = value.to_owned();
                    }
                }
            }
            let mut collector = Collector(String::new());
            event.record(&mut collector);
            if !collector.0.is_empty() {
                self.errors.lock().unwrap().push(collector.0);
            }
        }
    }

    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

#[test]
fn arch_121_corrupt_texture_and_sequence_log_once_and_keep_placeholder() {
    common::gpu_test(
        "arch_121_corrupt_texture_and_sequence_log_once_and_keep_placeholder",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let errors = Arc::new(Mutex::new(Vec::new()));
            let subscriber = CountingSubscriber {
                errors: errors.clone(),
            };
            // Callsite interest is cached process-wide. While only one dispatcher is registered,
            // tracing computes a new callsite's interest from the registering thread's default
            // alone, so a concurrent test without a subscriber that reaches the texture error
            // callsite first would disable it for this test too (seen about once in 100 runs).
            // A second live dispatcher makes tracing consult every registered dispatcher.
            let _second_dispatcher = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());

            tracing::subscriber::with_default(subscriber, || {
                let mut cache = TextureCache::new(gpu.clone(), TextureCacheConfig::default(), |id| match id
                    .as_str()
                {
                    "bad/corrupt.ktx2" => Ok(b"not a valid ktx2 file".to_vec()),
                    "bad/corrupt.cstexseq" => Ok(b"frames = []\nframe_rate = -1\n".to_vec()),
                    _ => Err("not found in archive"),
                })
                .unwrap();

                let corrupt_id = asset_id("bad/corrupt.ktx2");
                let missing_id = asset_id("bad/missing.ktx2");
                let bad_seq_id = asset_id("bad/corrupt.cstexseq");

                let h_corrupt = cache.load(corrupt_id.clone());
                let h_missing = cache.load(missing_id.clone());
                let h_seq = cache.load_sequence(bad_seq_id.clone());
                pump_handle(&mut cache, &h_corrupt);
                pump_handle(&mut cache, &h_missing);
                pump_sequence(&mut cache, &h_seq);

                assert_eq!(h_corrupt.state(), LoadState::Failed);
                assert_eq!(h_missing.state(), LoadState::Failed);
                assert_eq!(h_seq.state(), LoadState::Failed);
                assert_eq!(cache.live_gpu_textures(), 0);
                // ENG-056: the failed live textures and sequence are listed, sorted, for a caller to report.
                assert_eq!(
                    cache.failed_ids(),
                    [bad_seq_id.clone(), corrupt_id.clone(), missing_id.clone()]
                );

                // Corrupt textures and sequences still render the mid-grey placeholder without panicking.
                let size = PixelSize::new(4, 4);
                let expected_grey = solid_image(size, DEFAULT_PLACEHOLDER_RGBA);
                assert_matches(
                    "arch_121_corrupt_ktx2_placeholder",
                    &expected_grey,
                    &render_view(&gpu, size, &h_corrupt.view()),
                )
                .unwrap();
                assert_matches(
                    "arch_121_corrupt_seq_placeholder",
                    &expected_grey,
                    &render_view(&gpu, size, &h_seq.view_at(0.5)),
                )
                .unwrap();

                // Drop and reload the same corrupt asset IDs: errors must NOT be logged a second time.
                drop(h_corrupt);
                drop(h_missing);
                drop(h_seq);
                cache.prune();

                let h_corrupt2 = cache.load(corrupt_id.clone());
                let h_missing2 = cache.load(missing_id.clone());
                let h_seq2 = cache.load_sequence(bad_seq_id.clone());
                pump_handle(&mut cache, &h_corrupt2);
                pump_handle(&mut cache, &h_missing2);
                pump_sequence(&mut cache, &h_seq2);
                assert_eq!(h_corrupt2.state(), LoadState::Failed);
                assert_eq!(h_missing2.state(), LoadState::Failed);
                assert_eq!(h_seq2.state(), LoadState::Failed);
            });

            let recorded = errors.lock().unwrap();
            assert_eq!(
                recorded
                    .iter()
                    .filter(|id| id.as_str() == "bad/corrupt.ktx2")
                    .count(),
                1,
                "corrupt KTX2 should be logged exactly once: {recorded:?}"
            );
            assert_eq!(
                recorded
                    .iter()
                    .filter(|id| id.as_str() == "bad/missing.ktx2")
                    .count(),
                1,
                "missing texture should be logged exactly once: {recorded:?}"
            );
            assert_eq!(
                recorded
                    .iter()
                    .filter(|id| id.as_str() == "bad/corrupt.cstexseq")
                    .count(),
                1,
                "corrupt sequence should be logged exactly once: {recorded:?}"
            );
        },
    );
}

#[test]
fn tex_014_bounded_in_flight_queue_and_config_validation() {
    common::gpu_test("tex_014_bounded_in_flight_queue_and_config_validation", || {
        let gpu = GpuDevice::headless().unwrap();

        // Invalid configs return an error without panicking.
        for bad in [
            TextureCacheConfig {
                upload_budget: 0,
                ..Default::default()
            },
            TextureCacheConfig {
                worker_threads: 0,
                ..Default::default()
            },
            TextureCacheConfig {
                max_in_flight: 0,
                ..Default::default()
            },
        ] {
            assert!(TextureCache::new(gpu.clone(), bad, |_| Err::<Vec<u8>, _>("unused")).is_err());
        }

        // Queue 8 textures through a cache with 1 worker and max_in_flight = 2.
        let mut assets = HashMap::new();
        let mut ids = Vec::new();
        for i in 0..8u8 {
            let id = asset_id(&format!("batch/tex_{i}.ktx2"));
            assets.insert(id.clone(), solid_rgba_ktx2(4, 4, [i * 30, 100, 200, 255], None));
            ids.push(id);
        }
        let assets = Arc::new(assets);
        let mut cache = TextureCache::new(
            gpu.clone(),
            TextureCacheConfig {
                worker_threads: 1,
                max_in_flight: 2,
                upload_budget: 128,
                ..Default::default()
            },
            move |id| assets.get(id).cloned().ok_or("missing"),
        )
        .unwrap();
        // ENG-040: the cache's own workers start with its first load, not before.
        assert_eq!(cache.worker_count(), 0);

        let handles: Vec<_> = ids.into_iter().map(|id| cache.load(id)).collect();
        assert_eq!(cache.worker_count(), 1);
        let deadline = Instant::now() + LOAD_TIMEOUT;
        while handles.iter().any(|h| !h.is_ready()) {
            assert!(
                Instant::now() < deadline,
                "timed out draining bounded worker queue"
            );
            let uploaded = cache.upload_frame().unwrap();
            assert!(uploaded <= 128);
            if handles.iter().any(|h| !h.is_ready()) {
                wait_for_progress(&mut cache, deadline, "the bounded worker queue");
            }
        }
        assert_eq!(cache.live_gpu_textures(), 8);

        // A row larger than the upload budget fails cleanly and keeps the placeholder.
        let wide = solid_rgba_ktx2(64, 1, [255, 0, 0, 255], None); // row_bytes = 256 > budget 128
        let mut tiny_cache = TextureCache::new(
            gpu.clone(),
            TextureCacheConfig {
                upload_budget: 128,
                worker_threads: 1,
                ..Default::default()
            },
            move |_| Ok::<_, &str>(wide.clone()),
        )
        .unwrap();
        let h_wide = tiny_cache.load(asset_id("batch/too_wide.ktx2"));
        pump_handle(&mut tiny_cache, &h_wide);
        assert_eq!(h_wide.state(), LoadState::Failed);
        assert_eq!(tiny_cache.live_gpu_textures(), 0);
    });
}

/// One colour per mip level, so the rendered top level names the level a quality kept.
const MIP_COLOURS: [[u8; 4]; 7] = [
    [240, 30, 30, 255],
    [30, 240, 30, 255],
    [30, 30, 240, 255],
    [240, 240, 30, 255],
    [240, 30, 240, 255],
    [30, 240, 240, 255],
    [120, 120, 120, 255],
];

/// A linear RGBA8 texture with its full mip chain, each level a solid `MIP_COLOURS` entry.
fn mip_chain_ktx2(width: u32, height: u32, lowq_skip: u32) -> Vec<u8> {
    let count = 32 - width.max(height).leading_zeros();
    let levels: Vec<Vec<u8>> = (0..count)
        .map(|mip| {
            let w = (width >> mip).max(1);
            let h = (height >> mip).max(1);
            MIP_COLOURS[mip as usize].repeat((w * h) as usize)
        })
        .collect();
    let slices: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
    write(&WriteTexture {
        info: TextureInfo {
            width,
            height,
            shape: TextureShape::D2,
            payload: Payload::Native(PixelFormat::Rgba8),
            color_space: ColorSpace::Linear,
            color_primaries: 1,
            premultiplied_alpha: false,
            metadata: Metadata {
                lowq_skip: Some(lowq_skip),
                ..Metadata::default()
            },
        },
        supercompression: Supercompression::None,
        levels: &slices,
        global_data: &[],
    })
    .unwrap()
}

/// The bound version's top level: its size on the GPU and the colour a draw samples from it.
fn assert_top_level(gpu: &GpuDevice, handle: &TextureHandle, size: (u32, u32), mip: usize) {
    let what = handle.id().as_str();
    assert_eq!(handle.state(), LoadState::Ready, "{what}");
    let info = handle.info().unwrap();
    let texture = handle.texture().unwrap();
    assert_eq!((info.width, info.height), size, "{what}");
    assert_eq!((texture.width(), texture.height()), size, "{what}");
    let image_size = PixelSize::new(8, 8);
    assert_matches(
        &format!("t_set_06_{}", what.replace(['/', '.'], "_")),
        &solid_image(image_size, MIP_COLOURS[mip]),
        &render_view(gpu, image_size, &handle.view()),
    )
    .unwrap();
}

fn load_for(cache: &mut TextureCache, group: Option<TextureGroup>, id: &str) -> TextureHandle {
    cache.set_request_group(group);
    cache.load(asset_id(id))
}

// T-SET-06 (SET-021, TEX-012): top mip sizes per texture group, and a texture several groups
// request at the highest of their qualities, whether the later request comes before or after
// the texture is resident.
#[test]
fn t_set_06_top_mip_size_per_texture_group_and_a_shared_texture_at_the_higher_quality() {
    common::gpu_test(
        "t_set_06_top_mip_size_per_texture_group_and_a_shared_texture_at_the_higher_quality",
        || {
            use TextureGroup::{Characters, Objects, Terrain};

            let gpu = GpuDevice::headless().unwrap();
            // 16×8 with 5 levels and lowq_skip = 2: high keeps 16×8, medium 8×4, low 4×2.
            let bytes = Arc::new(mip_chain_ktx2(16, 8, 2));
            let config = TextureCacheConfig {
                quality: Quality::Medium,
                ..Default::default()
            };
            let mut cache = TextureCache::new(gpu.clone(), config, move |_| {
                Ok::<_, &str>(bytes.as_ref().clone())
            })
            .unwrap();
            // Terrain is `same`, so it and textures in no group use the overall medium.
            let qualities = TextureQualities {
                overall: Quality::Medium,
                groups: TextureGroups {
                    characters: Some(Quality::High),
                    objects: Some(Quality::Low),
                    terrain: None,
                },
            };
            assert_eq!(cache.set_qualities(qualities), 0, "nothing is resident yet");

            let characters = load_for(&mut cache, Some(Characters), "group/characters.ktx2");
            let objects = load_for(&mut cache, Some(Objects), "group/objects.ktx2");
            let terrain = load_for(&mut cache, Some(Terrain), "group/terrain.ktx2");
            let ui = load_for(&mut cache, None, "group/ui.ktx2");
            // Requested by objects (low) and characters (high) before it has loaded.
            let shared = load_for(&mut cache, Some(Objects), "group/shared.ktx2");
            let shared_again = load_for(&mut cache, Some(Characters), "group/shared.ktx2");
            assert!(shared.shares_resource(&shared_again));
            let resident = load_for(&mut cache, Some(Objects), "group/resident.ktx2");
            cache.finish_pending(LOAD_TIMEOUT).unwrap();

            assert_top_level(&gpu, &characters, (16, 8), 0);
            assert_top_level(&gpu, &objects, (4, 2), 2);
            assert_top_level(&gpu, &terrain, (8, 4), 1);
            assert_top_level(&gpu, &ui, (8, 4), 1);
            assert_top_level(&gpu, &shared, (16, 8), 0);
            assert_top_level(&gpu, &resident, (4, 2), 2);

            // A resident texture a further group requests rises to that group's quality...
            let resident_again = load_for(&mut cache, Some(Terrain), "group/resident.ktx2");
            assert!(resident.shares_resource(&resident_again));
            // ...and one requested by a lower group keeps its higher quality.
            let _characters_again = load_for(&mut cache, Some(Objects), "group/characters.ktx2");
            cache.finish_pending(LOAD_TIMEOUT).unwrap();
            assert_top_level(&gpu, &resident, (8, 4), 1);
            assert_top_level(&gpu, &characters, (16, 8), 0);
        },
    );
}

// T-SET-06 (ENG-066, SET-021): a quality change prepares again each resident texture whose
// effective quality changed, and only those; each keeps its current version bound until the
// new one has uploaded, then swaps to it and frees the old one.
#[test]
fn t_set_06_quality_change_prepares_resident_textures_again_and_keeps_the_old_view_until_uploaded() {
    common::gpu_test(
        "t_set_06_quality_change_prepares_resident_textures_again_and_keeps_the_old_view_until_uploaded",
        || {
            let gpu = GpuDevice::headless().unwrap();
            // 64×64 with 7 levels and lowq_skip = 2: low keeps 16×16, high 64×64.
            let bytes = Arc::new(mip_chain_ktx2(64, 64, 2));
            let budget = 4096usize;
            let config = TextureCacheConfig {
                quality: Quality::Low,
                upload_budget: budget,
                worker_threads: 1,
                ..Default::default()
            };
            let mut cache = TextureCache::new(gpu.clone(), config, move |_| {
                Ok::<_, &str>(bytes.as_ref().clone())
            })
            .unwrap();
            let terrain_low = TextureGroups {
                terrain: Some(Quality::Low),
                ..TextureGroups::default()
            };
            assert_eq!(
                cache.set_qualities(TextureQualities {
                    overall: Quality::Low,
                    groups: terrain_low,
                }),
                0
            );
            let ui = load_for(&mut cache, None, "swap/ui.ktx2");
            let terrain = load_for(&mut cache, Some(TextureGroup::Terrain), "swap/terrain.ktx2");
            cache.finish_pending(LOAD_TIMEOUT).unwrap();
            assert_top_level(&gpu, &ui, (16, 16), 2);
            assert_top_level(&gpu, &terrain, (16, 16), 2);
            let terrain_texture = terrain.texture().unwrap();
            assert_eq!(cache.live_gpu_textures(), 2);

            // The overall quality rises; terrain keeps its own low setting.
            let queued = cache.set_qualities(TextureQualities {
                overall: Quality::High,
                groups: terrain_low,
            });
            assert_eq!(queued, 1, "only the texture whose effective quality changed");

            // High is 21,844 bytes over a 4,096-byte budget: at least five frames end with the
            // new version part-uploaded beside the old one, which stays bound meanwhile.
            let mut frames_beside = 0usize;
            let deadline = Instant::now() + LOAD_TIMEOUT;
            loop {
                assert!(
                    Instant::now() < deadline,
                    "timed out preparing swap/ui.ktx2 again"
                );
                let uploaded = cache.upload_frame().unwrap();
                assert!(uploaded <= budget);
                if ui.info().unwrap().width == 64 {
                    break;
                }
                assert_top_level(&gpu, &ui, (16, 16), 2);
                if cache.live_gpu_textures() == 3 {
                    frames_beside += 1;
                }
                wait_for_progress(&mut cache, deadline, "the new version of swap/ui.ktx2");
            }
            assert!(
                frames_beside >= 5,
                "the new version uploaded beside the old one for {frames_beside} frames"
            );
            assert_top_level(&gpu, &ui, (64, 64), 0);
            assert_eq!(cache.live_gpu_textures(), 2, "the old version is freed");
            assert!(!cache.has_pending_work());

            // The terrain texture was not prepared again.
            assert!(terrain.texture().unwrap() == terrain_texture);
            assert_top_level(&gpu, &terrain, (16, 16), 2);
        },
    );
}
