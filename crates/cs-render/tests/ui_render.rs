mod common;

use cs_platform::window::PixelSize;
use cs_render::ui::UiRenderer;
use cs_render::{Color, GpuDevice, OffscreenTarget, wgpu};
use cs_ui::draw::{GlyphAtlasId, GlyphAtlasUpdate, UiDrawList, UiFilter, UiQuad, UiTexture};
use cs_ui::{placement::UiScale, tree::UiTree};

const PAGE: GlyphAtlasId = GlyphAtlasId(0);

#[allow(clippy::unwrap_used)]
fn pixels(target: &OffscreenTarget) -> Vec<[u8; 4]> {
    target.read_back().unwrap().rgba.as_chunks::<4>().0.to_vec()
}

fn rgba_texture(gpu: &GpuDevice, texels: &[u8; 16]) -> wgpu::TextureView {
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("synthetic layout image"),
        size: wgpu::Extent3d {
            width: 2,
            height: 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: 2,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    for (mip_level, width, data) in [(0, 2, texels.as_slice()), (1, 1, &[255; 4])] {
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                mip_level,
                ..texture.as_image_copy()
            },
            data,
            wgpu::TexelCopyBufferLayout {
                bytes_per_row: Some(width * 4),
                ..Default::default()
            },
            wgpu::Extent3d {
                width,
                height: width,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

#[test]
fn t_lay_04_scale_one_matches_every_pixel_with_wrapped_texels() {
    common::gpu_test(
        "t_lay_04_scale_one_matches_every_pixel_with_wrapped_texels",
        || {
            let size = PixelSize::new(9, 8);
            let mut target = OffscreenTarget::new(size).unwrap();
            let gpu = target.gpu().clone();
            eprintln!("UI GPU: {:?}", gpu.adapter().get_info());
            let mut renderer = UiRenderer::new(&gpu, target.options()).unwrap();
            let tiles = [
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [0, 0, 255, 255],
                [255, 255, 0, 255],
            ];
            let texture = rgba_texture(&gpu, &tiles.as_flattened().try_into().unwrap());

            let layout = cs_formats::layout::read(
                br#"
            format = 1
            design_size = [9, 8]
            [root]
            kind = "window"
            rect = [1, 1, 2, 2]
            [[root.children]]
            kind = "image"
            rect = [0, 0, 6, 6]
            texture = "textures/test.ktx2"
            uv = [-1.0, -1.0, 5.0, 5.0]
        "#,
            )
            .unwrap();
            let tree = UiTree::new(&layout.root, UiScale::default());
            let list = UiDrawList {
                quads: tree
                    .visible_nodes()
                    .filter_map(|(id, _)| tree.image_quad(id, 0xffff_ffff))
                    .collect(),
                ..Default::default()
            };
            let ui = renderer
                .prepare(size, &list, |id| {
                    assert_eq!(id, "textures/test.ktx2");
                    Some(texture.clone())
                })
                .unwrap();

            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            let expected = (0..size.height)
                .flat_map(|y| {
                    (0..size.width).map(move |x| {
                        // LAY-022 (Q-2254): uv -1..5 over a 2-texel texture wraps to texels 1, 0, 1, 0, 1, 0.
                        let wrap = [1, 0, 1, 0, 1, 0];
                        if (1..7).contains(&x) && (1..7).contains(&y) {
                            tiles[2 * wrap[y as usize - 1] + wrap[x as usize - 1]]
                        } else {
                            [0, 0, 0, 255]
                        }
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(pixels(&target), expected);
        },
    );
}

#[test]
fn lay_051_scaled_images_sample_linearly_from_the_base_mip() {
    common::gpu_test("lay_051_scaled_images_sample_linearly_from_the_base_mip", || {
        let size = PixelSize::new(4, 1);
        let mut target = OffscreenTarget::new(size).unwrap();
        let gpu = target.gpu().clone();
        let mut renderer = UiRenderer::new(&gpu, target.options()).unwrap();
        let texture = rgba_texture(
            &gpu,
            &[0, 0, 0, 255, 252, 0, 0, 255, 0, 0, 0, 255, 252, 0, 0, 255],
        );
        let list = UiDrawList {
            quads: vec![UiQuad {
                texture: UiTexture::Asset("textures/test.ktx2".into()),
                rect: [0.0, 0.0, 4.0, 1.0],
                uv: [0.0, 0.0, 2.0, 1.0],
                colour: 0xffff_ffff,
                filter: UiScale::resolve(Some(2.0), 1.0).filter(),
            }],
            ..Default::default()
        };
        let ui = renderer.prepare(size, &list, |_| Some(texture.clone())).unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
        // The edge pixels blend in the opposite edge's texel by a quarter: UVs past the texture wrap (LAY-022,
        // Q-2254), so pixel 0 mixes texel 0 with texel 1 and pixel 3 texel 1 with texel 0.
        assert_eq!(
            pixels(&target),
            [
                [63, 0, 0, 255],
                [63, 0, 0, 255],
                [189, 0, 0, 255],
                [189, 0, 0, 255]
            ]
        );
    });
}

#[test]
fn q1536_pending_ui_texture_uses_grey_in_developer_mode() {
    common::gpu_test("q1536_pending_ui_texture_uses_grey_in_developer_mode", || {
        let size = PixelSize::new(8, 8);
        let mut target = OffscreenTarget::new(size).unwrap();
        let mut renderer =
            UiRenderer::with_developer_placeholders(target.gpu(), target.options(), true).unwrap();
        let list = UiDrawList {
            quads: vec![UiQuad {
                texture: UiTexture::Asset("textures/pending.ktx2".into()),
                rect: [0.0, 0.0, 8.0, 8.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                colour: 0xffff_ffff,
                filter: UiFilter::Point,
            }],
            ..Default::default()
        };
        let ui = renderer.prepare(size, &list, |_| None).unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
        assert_eq!(
            pixels(&target),
            [cs_render::texture::DEFAULT_PLACEHOLDER_RGBA; 64]
        );
        let failed = renderer
            .prepare_with_textures(size, &list, |_| cs_render::ui::UiTextureView::Failed(None))
            .unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &failed).unwrap();
        let failed_pixels = pixels(&target);
        assert!(failed_pixels.contains(&[255, 0, 255, 255]));
        assert!(failed_pixels.contains(&[0, 0, 0, 255]));
    });
}

fn glyph([x, y]: [f32; 2], [width, height]: [f32; 2], [u, v]: [f32; 2], colour: u32) -> UiQuad {
    UiQuad {
        texture: UiTexture::GlyphAtlas(PAGE),
        rect: [x, y, x + width, y + height],
        uv: [u, v, u + width, v + height],
        colour,
        filter: UiFilter::Point,
    }
}

fn upload(origin: [u32; 2], size: [u32; 2], coverage: &[u8]) -> GlyphAtlasUpdate {
    GlyphAtlasUpdate::Upload {
        atlas: PAGE,
        origin,
        size,
        coverage: coverage.to_vec(),
    }
}

#[test]
fn t_uis_05_markup_colours_and_shadow_copies_draw_over_world_in_order() {
    common::gpu_test(
        "t_uis_05_markup_colours_and_shadow_copies_draw_over_world_in_order",
        || {
            let size = PixelSize::new(5, 3);
            let mut target = OffscreenTarget::new(size).unwrap();
            let gpu = target.gpu().clone();
            let mut renderer = UiRenderer::new(&gpu, target.options()).unwrap();

            // The CPU half emits this order for coloured text with the two UIS-064 shadow copies.
            let list = UiDrawList {
                quads: vec![
                    glyph([0.0, 0.0], [1.0, 1.0], [1.0, 1.0], 0xff00_0000),
                    glyph([2.0, 2.0], [1.0, 1.0], [1.0, 1.0], 0xff00_0000),
                    glyph([1.0, 1.0], [1.0, 1.0], [1.0, 1.0], 0xffff_0000),
                    glyph([2.0, 2.0], [1.0, 1.0], [1.0, 1.0], 0xff00_ff00),
                    glyph([3.0, 1.0], [1.0, 1.0], [2.0, 1.0], 0xff00_00ff),
                    glyph([4.0, 1.0], [1.0, 1.0], [1.0, 1.0], 0x8000_00ff),
                ],
                glyph_atlas_updates: vec![
                    GlyphAtlasUpdate::Create {
                        atlas: PAGE,
                        size: [4, 3],
                    },
                    upload([1, 1], [2, 1], &[255, 128]),
                ],
                ..Default::default()
            };
            let world = renderer
                .prepare(
                    size,
                    &UiDrawList {
                        quads: vec![UiQuad {
                            texture: UiTexture::Solid,
                            rect: [0.0, 0.0, 5.0, 3.0],
                            uv: [0.0; 4],
                            colour: 0xffff_ffff,
                            filter: UiFilter::Point,
                        }],
                        ..Default::default()
                    },
                    |_| None,
                )
                .unwrap();
            let ui = renderer.prepare(size, &list, |_| None).unwrap();
            target
                .render_with_ui(
                    Color::BLACK,
                    |pass| {
                        world.draw(pass);
                        pass.set_scissor_rect(0, 0, 1, 1);
                    },
                    &ui,
                )
                .unwrap();
            let white = [255, 255, 255, 255];
            let mixed = [127, 127, 255, 191];
            assert_eq!(
                pixels(&target),
                [
                    [0, 0, 0, 255],
                    white,
                    white,
                    white,
                    white,
                    white,
                    [255, 0, 0, 255],
                    white,
                    mixed,
                    mixed,
                    white,
                    white,
                    [0, 255, 0, 255],
                    white,
                    white,
                ]
            );
        },
    );
}

#[test]
fn t_str_03_crisp_coverage_survives_upload_and_eviction() {
    common::gpu_test("t_str_03_crisp_coverage_survives_upload_and_eviction", || {
        let size = PixelSize::new(3, 2);
        let mut target = OffscreenTarget::new(size).unwrap();
        let mut renderer = UiRenderer::new(target.gpu(), target.options()).unwrap();
        let mut list = UiDrawList {
            quads: vec![glyph([0.0, 0.0], [3.0, 2.0], [2.0, 1.0], 0xffff_ffff)],
            glyph_atlas_updates: vec![
                GlyphAtlasUpdate::Create {
                    atlas: PAGE,
                    size: [7, 4],
                },
                upload([2, 1], [3, 2], &[255, 0, 255, 0, 255, 0]),
            ],
            ..Default::default()
        };
        let black = [0, 0, 0, 255];
        let white = [255; 4];
        let mut draw = |list: &UiDrawList, expected| {
            let ui = renderer.prepare(size, list, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            assert_eq!(pixels(&target), expected);
        };
        draw(&list, [white, black, white, black, white, black]);

        // A cache hit has no updates. An LRU replacement overwrites just the reused region.
        list.glyph_atlas_updates.clear();
        draw(&list, [white, black, white, black, white, black]);
        list.glyph_atlas_updates.push(upload([2, 1], [2, 1], &[0, 255]));
        draw(&list, [black, white, white, black, white, black]);

        let remove = UiDrawList {
            glyph_atlas_updates: vec![GlyphAtlasUpdate::Remove { atlas: PAGE }],
            ..Default::default()
        };
        renderer.prepare(size, &remove, |_| None).unwrap();
        list.glyph_atlas_updates.clear();
        let ui = renderer.prepare(size, &list, |_| None).unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
        assert_eq!(pixels(&target), [black; 6]);
        list.glyph_atlas_updates = vec![
            GlyphAtlasUpdate::Create {
                atlas: PAGE,
                size: [7, 4],
            },
            upload([6, 3], [2, 2], &[255; 4]),
        ];
        let ui = renderer.prepare(size, &list, |_| None).unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
        assert_eq!(pixels(&target), [black; 6]);
        list.glyph_atlas_updates.pop();
        let ui = renderer.prepare(size, &list, |_| None).unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
        assert_eq!(pixels(&target), [black; 6]);
    });
}

#[test]
fn t_hud_15_minimap_gpu_uv_alpha_arrow_and_opaque_overlays() {
    use cs_render::hud::minimap;

    common::gpu_test("t_hud_15_minimap_gpu_uv_alpha_arrow_and_opaque_overlays", || {
        let size = PixelSize::new(32, 20);
        let mut target = OffscreenTarget::new(size).unwrap();
        let gpu = target.gpu().clone();
        let mut renderer = UiRenderer::new(&gpu, target.options()).unwrap();
        let texture = rgba_texture(
            &gpu,
            &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255],
        );
        let mut list = UiDrawList::default();
        list.quads.push(minimap::picture(
            "fixture",
            [2.0, 2.0, 26.0, 18.0],
            [0.0, 0.5, 0.5, 1.0],
            128,
            UiFilter::Point,
        ));
        minimap::dot(&mut list, [14.0, 10.0], 2.0, 4.0, 0xffff4040, 0xff000000);
        minimap::arrow(
            &mut list,
            [14.0, 10.0],
            5.0,
            std::f32::consts::FRAC_PI_2,
            0xff00ff00,
            None,
        );
        minimap::dot(&mut list, [14.0, 10.0], 2.0, 4.0, 0xffffff00, 0xff000000);
        minimap::arrow(
            &mut list,
            [24.0, 10.0],
            3.0,
            std::f32::consts::FRAC_PI_2,
            0xff00ff00,
            Some("fixture"),
        );
        let ui = renderer
            .prepare(size, &list, |id| {
                assert_eq!(id, "fixture");
                Some(texture.clone())
            })
            .unwrap();
        target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
        let rgba = pixels(&target);
        let get = |x: usize, y: usize| rgba[y * size.width as usize + x];
        let [r, g, b, _] = get(4, 4);
        assert_eq!((r, g, b), (0, 0, 128));
        assert_eq!(get(0, 0), [0, 0, 0, 255]);
        assert_eq!(get(13, 9), [255, 255, 0, 255]);
        assert_eq!(get(12, 8), [0, 0, 0, 255]);
        assert_eq!(get(17, 9), [0, 255, 0, 255]);
        assert_eq!(get(25, 8), [255, 0, 0, 255]);
    });
}

/// A `size` × `size` texture whose texel (u, v) is (17u, 17v, 0), so each pixel names the texel it shows.
fn coordinate_texture(gpu: &GpuDevice, size: u32) -> wgpu::TextureView {
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("synthetic coordinate image"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let texels = (0..size)
        .flat_map(|v| (0..size).flat_map(move |u| [17 * u as u8, 17 * v as u8, 0, 255]))
        .collect::<Vec<_>>();
    gpu.queue().write_texture(
        texture.as_image_copy(),
        &texels,
        wgpu::TexelCopyBufferLayout {
            bytes_per_row: Some(size * 4),
            ..Default::default()
        },
        wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
    );
    texture.create_view(&Default::default())
}

#[test]
fn lay_051_q2006_point_sampled_pixels_on_a_texel_boundary_show_the_higher_texel() {
    common::gpu_test(
        "lay_051_q2006_point_sampled_pixels_on_a_texel_boundary_show_the_higher_texel",
        || {
            let size = PixelSize::new(14, 14);
            let mut target = OffscreenTarget::new(size).unwrap();
            let gpu = target.gpu().clone();
            let mut renderer = UiRenderer::new(&gpu, target.options()).unwrap();
            let texture = coordinate_texture(&gpu, 14);
            // 12 texels from texel 1 over 10 pixels from pixel 2 (x) and 3 (y), as the HP bar's fill rows.
            let list = UiDrawList {
                quads: vec![UiQuad {
                    texture: UiTexture::Asset("textures/test.ktx2".into()),
                    rect: [2.0, 3.0, 12.0, 13.0],
                    uv: [1.0, 1.0, 13.0, 13.0],
                    colour: 0xffff_ffff,
                    filter: UiFilter::Point,
                }],
                ..Default::default()
            };
            let ui = renderer.prepare(size, &list, |_| Some(texture.clone())).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();

            // ⌊1 + (i + ½) × 12 ÷ 10⌋: pixels 2 and 7 sample exactly 3.0 and 9.0 and show texels 4 and 10.
            let texel = |i: u32| 1 + (2 * i + 1) * 12 / 20;
            assert_eq!(
                (0..10).map(texel).collect::<Vec<_>>(),
                [1, 2, 4, 5, 6, 7, 8, 10, 11, 12]
            );
            let expected = (0..size.height)
                .flat_map(|y| {
                    (0..size.width).map(move |x| {
                        if (2..12).contains(&x) && (3..13).contains(&y) {
                            [17 * texel(x - 2) as u8, 17 * texel(y - 3) as u8, 0, 255]
                        } else {
                            [0, 0, 0, 255]
                        }
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(pixels(&target), expected);
        },
    );
}
