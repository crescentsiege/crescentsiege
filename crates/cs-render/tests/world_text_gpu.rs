//! World text uses the M4 atlas and the normal GPU UI batch.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use cs_formats::{font::roles, layout};
use cs_platform::window::PixelSize;
use cs_profile::engine::hud::{TextEffect, TextStyle};
use cs_render::{
    Color, LoadState, OffscreenTarget, TextureCache, TextureCacheConfig,
    hud::world_text::{self, Label, Line, View},
    shading::{Camera, Vec3},
    ui::UiRenderer,
};
use cs_ui::{
    controls::{ControlSettings, Controls},
    draw::{GlyphAtlasUpdate, UiDrawList, UiFilter, UiQuad, UiTexture},
    placement::UiScale,
    text::{AtlasConfig, TextDraw, TextEngine},
    tree::UiTree,
};

fn controls() -> Controls {
    controls_with_atlas(AtlasConfig::default())
}

fn controls_with_atlas(config: AtlasConfig) -> Controls {
    let roles = roles::read(
        br#"
[roles.ui]
regular = "fonts/test.ttf"
mode = "crisp"
shaping = "plain"
"#,
    )
    .unwrap();
    let bytes =
        Arc::<[u8]>::from(&include_bytes!("../../cs-testdata/fixtures/layout-preview/squares.ttf")[..]);
    Controls::new(
        TextEngine::with_atlas(roles, |_| Some(Arc::clone(&bytes)), config).unwrap(),
        ControlSettings::default(),
    )
}

#[test] // T-STR-10, TST-044, STR-023.
fn t_str_10_glyph_atlas_recovers_after_frame_failure_loading_and_capacity() {
    common::gpu_test(
        "t_str_10_glyph_atlas_recovers_after_frame_failure_loading_and_capacity",
        || {
            let size = PixelSize::new(64, 32);
            let mut target = OffscreenTarget::new(size).unwrap();
            let gpu = target.gpu().clone();
            let mut renderer = UiRenderer::new(&gpu, target.options()).unwrap();
            let mut text = controls().text;
            let draw = |text: &mut TextEngine, sizes: &[f32]| {
                let mut list = UiDrawList::default();
                let mut frame = text.begin_frame(&mut list);
                for (index, &size) in sizes.iter().enumerate() {
                    let font = layout::Font {
                        role: "ui".into(),
                        size,
                        bold: false,
                        italic: false,
                    };
                    frame
                        .draw(
                            &font,
                            1.0,
                            "A",
                            TextDraw {
                                origin: [index as f32 * 24.0, 0.0],
                                ..Default::default()
                            },
                        )
                        .unwrap();
                }
                list
            };
            let centre_pixel = |quad: &UiQuad, rgba: &[u8]| {
                let [left, top, right, bottom] = quad.rect;
                let x = ((left + right) / 2.0) as usize;
                let y = ((top + bottom) / 2.0) as usize;
                rgba.as_chunks::<4>().0[y * size.width as usize + x]
            };

            // A measurement-only draw builds the page and first glyph without reaching the GPU.
            let skipped = draw(&mut text, &[12.0]);
            assert!(matches!(
                skipped.glyph_atlas_updates[0],
                GlyphAtlasUpdate::Create { .. }
            ));
            drop(skipped);
            let next = draw(&mut text, &[12.0, 16.0]);
            assert!(matches!(
                next.glyph_atlas_updates.as_slice(),
                [GlyphAtlasUpdate::Upload { .. }]
            ));
            let journal = next.glyph_atlas_snapshot.as_ref().unwrap();
            assert!(matches!(
                journal.pending(None).1.as_slice(),
                [
                    GlyphAtlasUpdate::Create { .. },
                    GlyphAtlasUpdate::Upload { .. },
                    GlyphAtlasUpdate::Upload { .. },
                ]
            ));
            let ui = renderer.prepare(size, &next, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            let image = target.read_back().unwrap();
            assert_eq!(next.quads.len(), 2);
            assert!(
                next.quads
                    .iter()
                    .all(|quad| centre_pixel(quad, &image.rgba) == [255; 4])
            );

            // A fresh renderer can also draw a frame containing only cache hits.
            let mut fresh = UiRenderer::new(&gpu, target.options()).unwrap();
            let cached = draw(&mut text, &[12.0, 16.0]);
            assert!(cached.glyph_atlas_updates.is_empty());
            let ui = fresh.prepare(size, &cached, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            assert_eq!(target.read_back().unwrap().rgba, image.rgba);

            // Fail preparation after text creates a page and writes its glyph. The writes
            // are acknowledged even though the malformed solid quad prevents a draw.
            text.clear_glyphs();
            let mut rejected = draw(&mut text, &[12.0]);
            rejected.quads.push(UiQuad {
                texture: UiTexture::Solid,
                rect: [f32::NAN, 0.0, 1.0, 1.0],
                uv: [0.0; 4],
                colour: 0xffff_ffff,
                filter: UiFilter::Point,
            });
            assert!(matches!(
                renderer.prepare(size, &rejected, |_| None),
                Err(cs_render::ui::UiError::QuadCoordinates)
            ));
            let version = rejected.glyph_atlas_snapshot.as_ref().unwrap();
            assert!(version.pending(None).1.is_empty());
            let mut recovered = draw(&mut text, &[12.0]);
            assert!(recovered.glyph_atlas_updates.is_empty());
            let ui = renderer.prepare(size, &recovered, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            assert_eq!(
                centre_pixel(&recovered.quads[0], &target.read_back().unwrap().rgba),
                [255; 4]
            );

            // Leave the worker result pending to hold the texture in Loading.
            let mut cache = TextureCache::new(
                gpu.clone(),
                TextureCacheConfig {
                    color_pipeline: target.options().color_pipeline,
                    ..Default::default()
                },
                |_| Err::<Vec<u8>, _>("synthetic texture load failure"),
            )
            .unwrap();
            let loading = cache.load_asset("textures/pending.ktx2".parse().unwrap());
            assert_eq!(loading.state(), LoadState::Loading);
            recovered.quads.push(UiQuad {
                texture: UiTexture::Asset("textures/pending.ktx2".into()),
                rect: [48.0, 0.0, 64.0, 16.0],
                uv: [0.0, 0.0, 16.0, 16.0],
                colour: 0xffff_ffff,
                filter: UiFilter::Point,
            });
            recovered.quads.push(UiQuad {
                texture: UiTexture::Asset("textures/missing.ktx2".into()),
                rect: [48.0, 16.0, 64.0, 32.0],
                uv: [0.0, 0.0, 16.0, 16.0],
                colour: 0xffff_ffff,
                filter: UiFilter::Point,
            });
            let ui = renderer
                .prepare(size, &recovered, |id| {
                    (id == "textures/pending.ktx2").then(|| loading.view_at(0.0))
                })
                .unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            let image = target.read_back().unwrap();
            assert_eq!(
                centre_pixel(&recovered.quads[2], &image.rgba),
                [128, 128, 128, 255]
            );
            assert_eq!(
                centre_pixel(&recovered.quads[1], &image.rgba),
                [128, 128, 128, 255]
            );
            assert_eq!(centre_pixel(&recovered.quads[0], &image.rgba), [255; 4]);
            let after_loading = draw(&mut text, &[12.0]);
            let ui = renderer.prepare(size, &after_loading, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            assert_eq!(
                centre_pixel(&after_loading.quads[0], &target.read_back().unwrap().rgba),
                [255; 4]
            );

            // A bogus glyph reference is contained to text and invalidates the CPU cache.
            let mut invalid = draw(&mut text, &[12.0]);
            invalid.quads[0].texture = UiTexture::GlyphAtlas(cs_ui::draw::GlyphAtlasId(u32::MAX));
            let ui = renderer.prepare(size, &invalid, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            let rebuilt = draw(&mut text, &[12.0]);
            assert!(matches!(
                rebuilt.glyph_atlas_updates.as_slice(),
                [GlyphAtlasUpdate::Create { .. }, GlyphAtlasUpdate::Upload { .. },]
            ));
            let ui = renderer.prepare(size, &rebuilt, |_| None).unwrap();
            target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
            assert_eq!(
                centre_pixel(&rebuilt.quads[0], &target.read_back().unwrap().rgba),
                [255; 4]
            );

            // Size the only page to hold either glyph in the pair. Repeating the same
            // overflowing draw must give the deferred second glyph a turn.
            let probe = draw(&mut controls().text, &[12.0, 16.0]);
            let page_size = probe.glyph_atlas_updates.iter().fold([4, 4], |mut page, update| {
                if let GlyphAtlasUpdate::Upload { size, .. } = update {
                    page[0] = page[0].max(size[0]);
                    page[1] = page[1].max(size[1]);
                }
                page
            });
            let mut text = controls_with_atlas(AtlasConfig {
                page_size,
                max_pages: 1,
            })
            .text;
            let mut left = Vec::new();
            for _ in 0..2 {
                let frame = draw(&mut text, &[12.0, 16.0]);
                assert_eq!(frame.quads.len(), 1);
                let ui = renderer.prepare(size, &frame, |_| None).unwrap();
                target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
                assert_eq!(
                    centre_pixel(&frame.quads[0], &target.read_back().unwrap().rgba),
                    [255; 4]
                );
                left.push(frame.quads[0].rect[0]);
            }
            assert!(left[0] < 24.0 && left[1] >= 24.0);
        },
    );
}

fn view(size: PixelSize) -> View {
    let camera = Camera::perspective(
        Vec3::ZERO,
        -Vec3::Z,
        Vec3::Y,
        1.0,
        size.width as f32 / size.height as f32,
        1.0,
        10.0,
    )
    .unwrap();
    View::new(camera, size)
}

fn line(text: &str, colour: u32, effect: TextEffect, wrap: Option<f32>) -> Line {
    Line {
        text: text.into(),
        style: TextStyle {
            role: "name_plate".into(),
            size: 12.0,
            bold: false,
            colour,
            effect,
        },
        colour,
        wrap,
    }
}

fn label(z: f32, lines: Vec<Line>) -> Label {
    Label {
        entity: 0,
        position: Vec3::new(0.0, 0.0, z),
        anchor: Vec3::new(0.0, 0.0, z),
        lines,
        gap: 5.0,
        name_symbols: Vec::new(),
        name_decoration: None,
    }
}

#[test]
fn t_hud_07_projected_plate_pass_draws_in_order_before_windows() {
    common::gpu_test(
        "t_hud_07_projected_plate_pass_draws_in_order_before_windows",
        || {
            let size = PixelSize::new(128, 128);
            let mut target = OffscreenTarget::new(size).unwrap();
            let mut renderer = UiRenderer::new(target.gpu(), target.options()).unwrap();
            let view = view(size);
            assert_eq!(view.project(Vec3::new(0.01, 0.01, -2.0)), Some([64.0, 63.0]));
            assert_eq!(view.project(Vec3::new(0.0, 0.0, -0.5)), None);
            assert_eq!(view.project(Vec3::new(0.0, 0.0, -11.0)), None);
            assert_eq!(view.project(Vec3::Z), None);

            let window = layout::read(
                br#"
format = 1
design_size = [128, 128]
[root]
kind = "window"
rect = [0, 0, 128, 128]
[[root.children]]
kind = "text"
rect = [64, 43, 128, 64]
font = { role = "ui", size = 12.0 }
colour = 0xff0000ff
text = { literal = "A" }
"#,
            )
            .unwrap();
            let tree = UiTree::new(&window.root, UiScale::default());
            let mut controls = controls();
            let mut draw = UiDrawList::default();
            controls.draw_layout(&tree, &mut draw).unwrap();
            assert_eq!(draw.quads.len(), 1);
            let labels = [
                label(
                    -2.0,
                    vec![
                        line("A", 0xff00ff00, TextEffect::Shadow, None),
                        line("AA", 0xffffff00, TextEffect::None, None),
                    ],
                ),
                label(-8.0, vec![line("A", 0xffff0000, TextEffect::None, None)]),
                label(-0.5, vec![line("A", 0xffff00ff, TextEffect::None, None)]),
                label(-11.0, vec![line("A", 0xff00ffff, TextEffect::None, None)]),
            ];
            world_text::draw(&mut controls.text_frame(&mut draw), view, &labels, 1.0).unwrap();
            let quads: Vec<_> = draw.quads.iter().map(|quad| (quad.colour, quad.rect)).collect();
            assert_eq!(
                quads,
                [
                    (0xffff0000, [60.0, 48.0, 68.0, 56.0]),
                    (0xff000000, [59.0, 47.0, 67.0, 55.0]),
                    (0xff000000, [61.0, 49.0, 69.0, 57.0]),
                    (0xff00ff00, [60.0, 48.0, 68.0, 56.0]),
                    (0xffffff00, [56.0, 27.0, 64.0, 35.0]),
                    (0xffffff00, [64.0, 27.0, 72.0, 35.0]),
                    (0xff0000ff, [64.0, 48.0, 72.0, 56.0]),
                ]
            );
            let ui = renderer.prepare(size, &draw, |_| None).unwrap();
            target.render_with_ui(Color::WHITE, |_| {}, &ui).unwrap();
            let image = target.read_back().unwrap();
            let pixel = |x: usize, y: usize| image.rgba.as_chunks::<4>().0[y * 128 + x];
            assert_eq!(pixel(61, 50), [0, 255, 0, 255]);
            assert_eq!(pixel(65, 50), [0, 0, 255, 255]);
            assert_eq!(pixel(59, 47), [0, 0, 0, 255]);
            assert_eq!(pixel(56, 27), [255, 255, 0, 255]);

            // Anchors overlap in projection, but their heights and depths may differ from the subjects'.
            let mut near = label(-8.0, vec![line("A", 0xff0000ff, TextEffect::None, None)]);
            near.entity = 1;
            near.position.z = -2.0;
            let mut far_larger_id = label(-2.0, vec![line("A", 0xffff0000, TextEffect::None, None)]);
            far_larger_id.entity = 3;
            far_larger_id.position.z = -8.0;
            let mut far_smaller_id = label(-3.0, vec![line("A", 0xff00ff00, TextEffect::None, None)]);
            far_smaller_id.entity = 2;
            far_smaller_id.position.z = -8.0;
            let mut draw = UiDrawList::default();
            world_text::draw(
                &mut controls.text_frame(&mut draw),
                view,
                &[near, far_larger_id, far_smaller_id],
                2.0,
            )
            .unwrap();
            let quads: Vec<_> = draw.quads.iter().map(|quad| (quad.colour, quad.rect)).collect();
            assert_eq!(
                quads,
                [
                    (0xff00ff00, [56.0, 32.0, 72.0, 48.0]),
                    (0xffff0000, [56.0, 32.0, 72.0, 48.0]),
                    (0xff0000ff, [56.0, 32.0, 72.0, 48.0]),
                ]
            );
        },
    );
}

#[test]
fn t_hud_08_balloon_wraps_at_280_pixels_and_explicit_line_feeds() {
    common::gpu_test(
        "t_hud_08_balloon_wraps_at_280_pixels_and_explicit_line_feeds",
        || {
            let size = PixelSize::new(360, 128);
            let mut target = OffscreenTarget::new(size).unwrap();
            let mut renderer = UiRenderer::new(target.gpu(), target.options()).unwrap();
            let mut controls = controls();
            let mut draw = UiDrawList::default();
            let text = format!("{}\nAA", "A".repeat(36));
            let labels = [label(
                -2.0,
                vec![line(&text, 0xffffffff, TextEffect::Outline, Some(280.0))],
            )];
            world_text::draw(&mut controls.text_frame(&mut draw), view(size), &labels, 1.0).unwrap();
            let ui = renderer.prepare(size, &draw, |_| None).unwrap();
            target
                .render_with_ui(
                    Color {
                        r: 1.0,
                        g: 0.0,
                        b: 0.0,
                        a: 1.0,
                    },
                    |_| {},
                    &ui,
                )
                .unwrap();
            let image = target.read_back().unwrap();
            let pixels = image.rgba.as_chunks::<4>().0;
            for (y, width) in [(16, 280), (32, 8), (48, 16)] {
                let row = &pixels[y * 360..(y + 1) * 360];
                assert_eq!(row.iter().filter(|&&pixel| pixel == [255; 4]).count(), width);
                let left = (360 - width) / 2;
                assert_eq!(row[left - 1], [0, 0, 0, 255]);
                assert_eq!(row[left - 2], [255, 0, 0, 255]);
            }
            let mut scaled = UiDrawList::default();
            world_text::draw(&mut controls.text_frame(&mut scaled), view(size), &labels, 2.0).unwrap();
            let same_row: Vec<_> = scaled
                .quads
                .iter()
                .filter(|quad| quad.colour == 0xffffffff)
                .map(|quad| quad.rect[1])
                .collect();
            assert_eq!(same_row.len(), 38);
            assert_eq!(same_row.iter().filter(|&&y| y == same_row[0]).count(), 35);
        },
    );
}

#[test]
fn t_hud_09_bold_damage_glyph_rises_with_its_outline_and_fades() {
    common::gpu_test(
        "t_hud_09_bold_damage_glyph_rises_with_its_outline_and_fades",
        || {
            let size = PixelSize::new(128, 128);
            let view = view(size);
            let roles = roles::read(
                br#"
[roles.damage]
regular = "fonts/regular.ttf"
bold = "fonts/bold.ttf"
mode = "crisp"
shaping = "plain"
"#,
            )
            .unwrap();
            let mut engine = TextEngine::new(roles, |id| {
                let bytes: &[u8] = match id {
                    "fonts/regular.ttf" => include_bytes!("../../cs-testdata/fixtures/captures/regular.ttf"),
                    "fonts/bold.ttf" => include_bytes!("../../cs-testdata/fixtures/captures/bold.ttf"),
                    _ => return None,
                };
                Some(Arc::from(bytes))
            })
            .unwrap();
            let mut target = OffscreenTarget::new(size).unwrap();
            let mut renderer = UiRenderer::new(target.gpu(), target.options()).unwrap();
            let mut digit = line("5", 0xffffff00, TextEffect::Outline, None);
            digit.style.role = "damage".into();
            digit.style.size = 14.0;
            digit.style.bold = true;
            let mut label = label(-2.0, vec![digit]);
            label.gap = 0.0;

            let mut draw = |label: &Label| {
                let mut list = UiDrawList::default();
                world_text::draw(
                    &mut engine.begin_frame(&mut list),
                    view,
                    std::slice::from_ref(label),
                    1.0,
                )
                .unwrap();
                assert_eq!(list.quads.len(), 9);
                let position = list.quads.last().unwrap().rect;
                let ui = renderer.prepare(size, &list, |_| None).unwrap();
                target.render_with_ui(Color::BLACK, |_| {}, &ui).unwrap();
                let peak = target
                    .read_back()
                    .unwrap()
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&[r, ..]| r)
                    .max();
                (position, peak)
            };
            let (start, peak) = draw(&label);
            assert_eq!(peak, Some(255));
            let initial_y = view.project(label.anchor).unwrap()[1];
            label.anchor.y += 0.25;
            label.lines.first_mut().unwrap().colour = 0x80ffff00;
            let (later, peak) = draw(&label);
            assert_eq!(
                start[1] - later[1],
                initial_y - view.project(label.anchor).unwrap()[1]
            );
            assert_eq!(peak, Some(128));
        },
    );
}
