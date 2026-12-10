//! Optional REF-034 pixel ownership for world captures.

use cs_formats::mesh::{Blend, BlendFactor};
use cs_platform::window::PixelSize;

use crate::colour::extent;
use crate::offscreen::read_rgba;
use crate::{GpuDevice, RenderError, wgpu};

/// The source of a visible pixel in the classic world scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum WorldCategory {
    #[default]
    Unclassified,
    Sky,
    Terrain,
    Object,
    Character,
    Effect,
}

impl WorldCategory {
    pub const ALL: [Self; 6] = [
        Self::Unclassified,
        Self::Sky,
        Self::Terrain,
        Self::Object,
        Self::Character,
        Self::Effect,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Unclassified => "unclassified",
            Self::Sky => "sky",
            Self::Terrain => "terrain",
            Self::Object => "object",
            Self::Character => "character",
            Self::Effect => "effect",
        }
    }

    pub fn colour(self) -> [u8; 4] {
        match self {
            Self::Unclassified => [0, 0, 0, 255],
            Self::Sky => [86, 180, 233, 255],
            Self::Terrain => [0, 158, 115, 255],
            Self::Object => [230, 159, 0, 255],
            Self::Character => [204, 121, 167, 255],
            Self::Effect => [240, 228, 66, 255],
        }
    }
}

#[derive(Debug, Clone)]
pub struct CategoryImage {
    pub size: PixelSize,
    pub pixels: Vec<WorldCategory>,
}

/// A diagnostic attachment from one scene. Read it after the scene has been submitted.
#[derive(Debug, Clone)]
pub struct CategoryOutput {
    gpu: GpuDevice,
    size: PixelSize,
    texture: wgpu::Texture,
}

impl CategoryOutput {
    pub fn read_back(&self) -> Result<CategoryImage, RenderError> {
        let rgba = read_rgba(&self.gpu, self.size, &self.texture)?;
        let pixels = rgba
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[id, ..]| {
                WorldCategory::ALL
                    .get(usize::from(id))
                    .copied()
                    .ok_or(RenderError::ReadbackIncomplete)
            })
            .collect::<Result<_, _>>()?;
        Ok(CategoryImage {
            size: self.size,
            pixels,
        })
    }
}

pub(super) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub(crate) fn color_target() -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format: FORMAT,
        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::RED,
    }
}

// Matches category_coverage.wgsl. Destination-dependent additive blends use the
// maximum possible source factor because the category pass does not have scene colour.
pub(crate) fn coverage_mode(blend: Blend) -> f64 {
    match blend {
        Blend::Opaque => 0.0,
        Blend::Factors {
            src,
            dst: BlendFactor::One,
        } => match src {
            BlendFactor::Zero => 2.0,
            BlendFactor::SrcColour => 4.0,
            BlendFactor::InvSrcColour => 5.0,
            BlendFactor::SrcAlpha => 6.0,
            BlendFactor::InvSrcAlpha => 7.0,
            _ => 3.0,
        },
        Blend::Factors { .. } => 1.0,
    }
}

pub(super) struct CategoryTarget {
    output: CategoryOutput,
    view: wgpu::TextureView,
    multisampled: Option<wgpu::TextureView>,
}

impl CategoryTarget {
    pub fn new(gpu: &GpuDevice, size: PixelSize, samples: u32) -> Result<Self, RenderError> {
        let device = gpu.device();
        let features = device.features();
        let flags = if features.contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES) {
            gpu.adapter().get_texture_format_features(FORMAT).flags
        } else {
            FORMAT.guaranteed_format_features(features).flags
        };
        if !flags.sample_count_supported(samples) {
            return Err(RenderError::Multisampling {
                samples,
                format: FORMAT,
            });
        }
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let texture = |sample_count, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("world categories"),
                size: extent(size),
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: attachment | usage,
                view_formats: &[],
            })
        };
        let output = texture(1, wgpu::TextureUsages::COPY_SRC);
        Ok(Self {
            view: output.create_view(&Default::default()),
            output: CategoryOutput {
                gpu: gpu.clone(),
                size,
                texture: output,
            },
            multisampled: (samples > 1).then(|| {
                texture(samples, wgpu::TextureUsages::TEXTURE_BINDING).create_view(&Default::default())
            }),
        })
    }

    pub fn attachment(&self, clear: WorldCategory) -> wgpu::RenderPassColorAttachment<'_> {
        wgpu::RenderPassColorAttachment {
            view: self.multisampled.as_ref().unwrap_or(&self.view),
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color {
                    r: f64::from(clear as u8) / 255.0,
                    ..wgpu::Color::BLACK
                }),
                store: wgpu::StoreOp::Store,
            },
        }
    }

    pub fn finish(
        self,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &mut Option<wgpu::RenderPipeline>,
    ) -> CategoryOutput {
        if let Some(source) = &self.multisampled {
            let device = self.output.gpu.device();
            let pipeline = pipeline.get_or_insert_with(|| resolve_pipeline(device));
            let input = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("multisampled world categories"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                }],
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("resolve world categories"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &input, &[]);
            pass.draw(0..3, 0..1);
        }
        self.output
    }
}

fn resolve_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("resolve world categories"),
        source: wgpu::ShaderSource::Wgsl(include_str!("../../shaders/category_resolve.wgsl").into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("resolve world categories"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("resolve_category"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests {
    use cs_formats::mesh::{AlphaSource, AlphaTest, ColourOp, Comparison, Filter, Texture2Mode};
    use wgpu::util::DeviceExt as _;

    use super::*;
    use crate::material::{Material, MaterialDefaults, MaterialTexture, MaterialViews};
    use crate::passes::{ClassicRenderer, Draw, DrawKind, DrawRange, PassSettings, WorldDraw};
    use crate::shading::{Camera, LightingSettings, Mat4, Scene, Vec3, Vertex};
    use crate::{Multisampling, OffscreenTarget, RenderOptions};

    #[test]
    fn ref_034_categories_follow_depth_and_texture_cutout_without_changing_the_image() {
        let gpu = GpuDevice::headless().unwrap();
        let size = PixelSize::new(48, 16);
        let scene = Scene {
            camera: Camera {
                view: Mat4::IDENTITY,
                projection: Mat4::IDENTITY,
                eye: Vec3::ZERO,
                far: 1.0,
            },
            ambient: [1.0; 3],
            fog: None,
            lighting: LightingSettings::default(),
        };
        let quad = |left, right, depth| {
            let vertex = |x, y, u, v| Vertex {
                position: [x, y, depth],
                uv0: [u, v],
                ..Vertex::default()
            };
            let verts = [
                vertex(left, -1.0, 0.0, 1.0),
                vertex(left, 1.0, 0.0, 0.0),
                vertex(right, -1.0, 1.0, 1.0),
                vertex(right, 1.0, 1.0, 0.0),
            ];
            let mut bytes = Vec::new();
            for i in [0, 2, 1, 2, 3, 1] {
                bytes.extend_from_slice(&verts[i].to_bytes());
            }
            gpu.device()
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("REF-034 synthetic quad"),
                    contents: &bytes,
                    usage: wgpu::BufferUsages::VERTEX,
                })
        };
        let terrain = quad(-1.0, 1.0, 0.8);
        let object = quad(-0.75, 0.25, 0.4);
        let character = quad(-0.1, 1.0, 0.6);
        let water = quad(0.7, 1.0, 0.2);
        let cutout = gpu.device().create_texture_with_data(
            gpu.queue(),
            &wgpu::TextureDescriptor {
                label: Some("REF-034 two-texel cutout"),
                size: wgpu::Extent3d {
                    width: 2,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255, 0, 0, 0, 255, 0, 0, 255],
        );
        let cutout = MaterialViews {
            first: Some(MaterialTexture {
                view: cutout.create_view(&Default::default()),
                uv_scale: [1.0; 2],
            }),
            second: None,
        };
        let plain = MaterialViews::default();
        let mut opaque = Material::default();
        opaque.lit = false;
        opaque.two_sided = true;
        opaque.colour_op = ColourOp::Texture;
        let mut tested = opaque.clone();
        tested.alpha_source = AlphaSource::Texture;
        tested.alpha_test = Some(AlphaTest::Compare(Comparison::Greater, 0.5));
        tested.filter = Some(Filter::Point);
        let mut water_material = tested.clone();
        water_material.alpha_test = Some(AlphaTest::Disabled);
        water_material.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };
        water_material.depth_write = false;
        fn draw<'mesh, 'state>(
            buffer: &'mesh wgpu::Buffer,
            kind: DrawKind,
            material: &'state Material,
            textures: &'state MaterialViews,
        ) -> Draw<'mesh, 'state> {
            Draw {
                vertices: buffer.slice(..),
                range: DrawRange::Vertices(0..6),
                material,
                textures,
                model: Mat4::IDENTITY,
                sort_position: Vec3::ZERO,
                lights: &[],
                kind,
            }
        }
        for multisampling in [Multisampling::Off, Multisampling::X4] {
            let options = RenderOptions {
                multisampling,
                ..Default::default()
            };
            let mut renderer = ClassicRenderer::new(&gpu, options).unwrap();
            let target = renderer.create_target(size).unwrap();
            let mut offscreen = OffscreenTarget::with_device(&gpu, size, options).unwrap();
            let mut render = |enabled| {
                let settings = PassSettings::default().with_world_categories(enabled);
                let mut frame = renderer.begin_frame(scene, MaterialDefaults::default(), settings);
                frame
                    .submit_world(
                        draw(&terrain, DrawKind::Shape, &opaque, &plain),
                        WorldDraw::Terrain {
                            blend: Texture2Mode::Modulate,
                            cell_mask: false,
                        },
                    )
                    .unwrap();
                frame
                    .submit(draw(&object, DrawKind::Shape, &tested, &cutout))
                    .unwrap();
                frame
                    .submit(draw(&character, DrawKind::Character, &opaque, &plain))
                    .unwrap();
                frame
                    .submit_world(
                        draw(&water, DrawKind::Shape, &water_material, &cutout),
                        WorldDraw::Pond,
                    )
                    .unwrap();
                let prepared = target.prepare(frame, wgpu::Color::BLACK, |_, _| {}).unwrap();
                let categories = prepared.category_output();
                offscreen
                    .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
                    .unwrap();
                (
                    offscreen.read_back().unwrap(),
                    categories.map(|output| output.read_back().unwrap()),
                )
            };
            let (before, categories) = render(false);
            assert!(categories.is_none());
            let (captured, categories) = render(true);
            let (after, disabled) = render(false);
            assert_eq!(captured.rgba, before.rgba);
            assert_eq!(after.rgba, before.rgba);
            assert!(disabled.is_none());
            let categories = categories.unwrap();
            let at = |x| categories.pixels[8 * size.width as usize + x];
            assert_eq!(at(10), WorldCategory::Terrain, "transparent texel over terrain");
            assert_eq!(
                at(24),
                WorldCategory::Object,
                "opaque texel occludes the character"
            );
            assert_eq!(at(34), WorldCategory::Character);
            assert_eq!(
                at(42),
                WorldCategory::Character,
                "zero-alpha water leaves the character"
            );
            assert_eq!(at(46), WorldCategory::Terrain, "visible water belongs to terrain");
        }
    }
}
