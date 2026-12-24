//! Screen-space quads and glyph textures (UIS-060, LAY-022, LAY-051, STR-023).

mod atlas;

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use cs_platform::window::{PixelSize, WindowContext};
use cs_ui::draw::{GlyphAtlasId, UiDrawList, UiFilter, UiTexture};
use wgpu::util::DeviceExt;

use crate::{
    ColourPipeline, FrameInfo, GpuDevice, OffscreenTarget, RenderError, RenderOptions, WindowRenderer,
    texture::{LoadState, TextureAsset},
};

use self::atlas::GlyphAtlases;

const INSTANCE_STRIDE: usize = 84;

#[derive(Debug, thiserror::Error)]
pub enum UiError {
    #[error(transparent)]
    Render(#[from] RenderError),
    #[error("invalid glyph atlas {atlas:?}: {reason}")]
    Atlas {
        atlas: GlyphAtlasId,
        reason: &'static str,
    },
    #[error("non-finite UI quad coordinates")]
    QuadCoordinates,
    #[error("UI quad buffer exceeds the device limits")]
    BufferSize,
}

/// A UI texture's current view or stand-in state.
#[derive(Debug)]
pub enum UiTextureView {
    /// A ready view or the texture cache's pending placeholder.
    View(wgpu::TextureView),
    /// A ready view whose colour is premultiplied by its alpha, such as an area model's own target: it composites
    /// ONE/INVSRCALPHA, so that it shows as its draws made straight over the window (IWN-023, Q-2033).
    Premultiplied(wgpu::TextureView),
    /// Pending, with no texture-specific placeholder available yet.
    Pending,
    /// Failed, with the cache's placeholder if available.
    Failed(Option<wgpu::TextureView>),
}

impl UiTextureView {
    /// Resolves still images and the current frame of a texture sequence.
    pub fn from_asset(asset: &TextureAsset, time: f64) -> Self {
        let frame = match asset {
            TextureAsset::Static(handle) => Some(handle.clone()),
            TextureAsset::Sequence(sequence) => sequence.frame_at(time),
        };
        match frame {
            Some(frame) if frame.state() == LoadState::Failed => Self::Failed(Some(frame.view())),
            Some(frame) => Self::View(frame.view()),
            None if asset.state() == LoadState::Failed => Self::Failed(None),
            None => Self::Pending,
        }
    }
}

impl UiTextureView {
    fn state(&self) -> UiTextureState<&wgpu::TextureView> {
        match self {
            Self::View(view) | Self::Premultiplied(view) => UiTextureState::Ready(view),
            Self::Pending => UiTextureState::Pending,
            Self::Failed(view) => UiTextureState::Failed(view.as_ref()),
        }
    }
}

/// A UI texture's load state, generic over its view so the stand-in choice is testable without a GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiTextureState<V> {
    /// The texture's view, or the cache's TEX-014 placeholder while it loads.
    Ready(V),
    /// Still loading, with no texture-specific placeholder yet.
    Pending,
    /// Failed, with the cache's TEX-014 placeholder if available.
    Failed(Option<V>),
}

/// What a UI asset quad samples (ENG-056, Q-1536).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiTextureChoice<V> {
    /// The view the texture cache gave: the texture, or its TEX-014 placeholder.
    Texture(V),
    /// The renderer's mid-grey TEX-014 placeholder.
    Placeholder,
    /// The developer-mode magenta and black checker.
    Checker,
}

/// ENG-056: the checker marks failed textures only, and only in developer mode; a texture still loading
/// shows TEX-014's placeholder in every mode (Q-1536). `state` is `None` for an unresolved quad.
fn choose_ui_texture<V>(state: Option<UiTextureState<V>>, developer: bool) -> UiTextureChoice<V> {
    match state {
        Some(UiTextureState::Ready(view)) => UiTextureChoice::Texture(view),
        Some(UiTextureState::Failed(_)) if developer => UiTextureChoice::Checker,
        Some(UiTextureState::Failed(Some(view))) => UiTextureChoice::Texture(view),
        Some(UiTextureState::Failed(None) | UiTextureState::Pending) | None => UiTextureChoice::Placeholder,
    }
}

impl From<Option<wgpu::TextureView>> for UiTextureView {
    fn from(view: Option<wgpu::TextureView>) -> Self {
        view.map_or(Self::Pending, Self::View)
    }
}

/// GPU resources for one stream of UI draw lists and glyph updates.
#[derive(Debug)]
pub struct UiRenderer {
    colour_pipeline: ColourPipeline,
    gpu: GpuDevice,
    pipelines: QuadPipelines,
    layout: wgpu::BindGroupLayout,
    point: wgpu::Sampler,
    linear: wgpu::Sampler,
    solid: wgpu::TextureView,
    placeholder: wgpu::TextureView,
    failed_checker: Option<wgpu::TextureView>,
    atlases: GlyphAtlases,
}

impl UiRenderer {
    /// Use the scene colour format and sample count of the receiving window or off-screen target.
    pub fn new(gpu: &GpuDevice, options: RenderOptions) -> Result<Self, UiError> {
        Self::with_developer_placeholders(gpu, options, false)
    }

    pub fn with_developer_placeholders(
        gpu: &GpuDevice,
        options: RenderOptions,
        developer: bool,
    ) -> Result<Self, UiError> {
        gpu.check_health()?;
        let device = gpu.device();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("UI texture layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("UI pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("UI quads"),
            source: wgpu::ShaderSource::Wgsl(include_str!("quad.wgsl").into()),
        });
        let pipeline = |kind, premultiplied| {
            quad_pipeline(device, &pipeline_layout, &shader, options, kind, premultiplied)
        };
        let pipelines = QuadPipelines {
            screen: [false, true].map(|premultiplied| pipeline(QuadPipeline::Screen, premultiplied)),
            character: [false, true].map(|premultiplied| pipeline(QuadPipeline::Character, premultiplied)),
        };

        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                // LAY-022 (Q-2254): UVs outside the texture wrap to its opposite edge.
                label: Some("UI wrap sampler"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::Repeat,
                mag_filter: filter,
                min_filter: filter,
                lod_max_clamp: 0.0,
                ..Default::default()
            })
        };
        let solid = device.create_texture_with_data(
            gpu.queue(),
            &wgpu::TextureDescriptor {
                label: Some("solid UI texel"),
                size: crate::colour::extent(PixelSize::new(1, 1)),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[255; 4],
        );
        let stand_in = |label, side, pixels: &[u8]| {
            device
                .create_texture_with_data(
                    gpu.queue(),
                    &wgpu::TextureDescriptor {
                        label: Some(label),
                        size: crate::colour::extent(PixelSize::new(side, side)),
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: options
                            .color_pipeline
                            .color_texture_format(wgpu::TextureFormat::Rgba8Unorm),
                        usage: wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    },
                    wgpu::util::TextureDataOrder::LayerMajor,
                    pixels,
                )
                .create_view(&Default::default())
        };
        let placeholder = stand_in(
            "UI texture placeholder",
            1,
            &crate::texture::DEFAULT_PLACEHOLDER_RGBA,
        );
        let failed_checker = developer.then(|| {
            let pixels: Vec<_> = (0..64)
                .flat_map(|i| {
                    if (i / 32 + (i % 8) / 4) % 2 == 0 {
                        [255, 0, 255, 255]
                    } else {
                        [0, 0, 0, 255]
                    }
                })
                .collect();
            stand_in("UI failed texture checker", 8, &pixels)
        });
        gpu.check_health()?;
        Ok(Self {
            colour_pipeline: options.color_pipeline,
            gpu: gpu.clone(),
            pipelines,
            layout,
            point: sampler(wgpu::FilterMode::Nearest),
            linear: sampler(wgpu::FilterMode::Linear),
            solid: solid.create_view(&Default::default()),
            placeholder,
            failed_checker,
            atlases: GlyphAtlases::default(),
        })
    }

    /// Invalidate CPU and GPU atlas contents when this renderer cannot finish its work.
    pub fn reset_glyph_cache(&mut self) {
        self.atlases.reset(&UiDrawList::default());
    }

    /// Applies the frame's ordered atlas updates and prepares quads in draw-list order.
    ///
    /// Resolve asset IDs to full-resolution, filterable 2D views in the scene's colour space.
    /// Submit this frame (or discard it) before preparing the next one: a later update can
    /// overwrite glyphs in a shared texture. Apply updates even for frames whose quads are skipped.
    pub fn prepare(
        &mut self,
        size: PixelSize,
        list: &UiDrawList,
        mut resolve: impl FnMut(&str) -> Option<wgpu::TextureView>,
    ) -> Result<PreparedUi, UiError> {
        self.prepare_with_textures(size, list, |id| resolve(id).into())
    }

    /// Prepares UI quads with an explicit failure state for developer diagnostics.
    pub fn prepare_with_textures(
        &mut self,
        size: PixelSize,
        list: &UiDrawList,
        mut resolve: impl FnMut(&str) -> UiTextureView,
    ) -> Result<PreparedUi, UiError> {
        if let Err(error) = self.gpu.check_health() {
            self.atlases.reset(list);
            return Err(error.into());
        }
        let atlas_ready = self.atlases.synchronize(&self.gpu, list);
        self.gpu.check_size(size)?;
        let device = self.gpu.device();
        let count = u32::try_from(list.quads.len()).map_err(|_| UiError::BufferSize)?;
        let byte_count = u64::from(count) * INSTANCE_STRIDE as u64;
        if byte_count > device.limits().max_buffer_size {
            return Err(UiError::BufferSize);
        }

        let mut atlas_ready = atlas_ready;
        if atlas_ready && list.quads.iter().any(|quad| {
            matches!(quad.texture, UiTexture::GlyphAtlas(atlas) if self.atlases.view(atlas).is_none())
        }) {
            tracing::warn!("UI quad refers to a missing glyph atlas page");
            self.atlases.reset(list);
            atlas_ready = false;
        }
        let mut views = HashMap::new();
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(usize::try_from(byte_count).map_err(|_| UiError::BufferSize)?)
            .map_err(|_| UiError::BufferSize)?;
        for quad in &list.quads {
            match &quad.texture {
                UiTexture::Asset(id) | UiTexture::MappedAsset { id, .. } => {
                    if let std::collections::hash_map::Entry::Vacant(slot) = views.entry(id.as_str()) {
                        slot.insert(resolve(id));
                    }
                }
                UiTexture::GlyphAtlas(_) | UiTexture::Solid | UiTexture::SolidTriangle => {}
            }

            let width = size.width as f32;
            let height = size.height as f32;
            let ndc = |[x, y]: [f32; 2]| [(x / width).mul_add(2.0, -1.0), (y / height).mul_add(-2.0, 1.0)];
            let [x0, y0, x1, y1] = quad.rect;
            let rect = [ndc([x0, y0]), ndc([x1, y1])].into_iter().flatten();
            let (mode, angle, uv) = match quad.texture {
                UiTexture::GlyphAtlas(_) => (1_u32, 0.0, quad.uv),
                UiTexture::Asset(ref id) | UiTexture::MappedAsset { ref id, .. }
                    if matches!(
                        choose_ui_texture(
                            views.get(id.as_str()).map(UiTextureView::state),
                            self.failed_checker.is_some()
                        ),
                        UiTextureChoice::Checker
                    ) =>
                {
                    (0, 0.0, [0.0, 0.0, 8.0, 8.0])
                }
                UiTexture::MappedAsset { angle, .. } => (2, angle, quad.uv),
                UiTexture::SolidTriangle => {
                    let [x, y, _, _] = quad.uv;
                    let [x, y] = ndc([x, y]);
                    (3, 0.0, [x, y, 0.0, 0.0])
                }
                // LAY-051 (Q-2006): point-sampled images pick each pixel's texel exactly in the shader.
                _ if quad.filter == UiFilter::Point => (4, 0.0, quad.uv),
                _ => (0, 0.0, quad.uv),
            };
            for value in rect.into_iter().chain(uv) {
                if !value.is_finite() {
                    return Err(UiError::QuadCoordinates);
                }
                bytes.extend_from_slice(&value.to_ne_bytes());
            }
            let [alpha, red, green, blue] = quad.colour.to_be_bytes();
            let mut colour = self.colour_pipeline.decode_rgba8([red, green, blue, alpha]);
            if premultiplied(&views, &quad.texture) {
                // The image's colour is already multiplied by its alpha; the tint's must be too.
                let [red, green, blue, alpha] = colour;
                colour = [red * alpha, green * alpha, blue * alpha, alpha];
            }
            bytes.extend(colour.into_iter().flat_map(f32::to_ne_bytes));
            bytes.extend_from_slice(&mode.to_ne_bytes());
            if !angle.is_finite() {
                return Err(UiError::QuadCoordinates);
            }
            let (sin, cos) = angle.sin_cos();
            for value in [sin, cos, width / height, height / width]
                .into_iter()
                .chain(quad.rect)
            {
                bytes.extend_from_slice(&value.to_ne_bytes());
            }
        }

        let mut groups = HashMap::new();
        let mut batches: Vec<Batch> = Vec::new();
        for (index, quad) in (0..count).zip(&list.quads) {
            let view = match &quad.texture {
                UiTexture::Asset(id) | UiTexture::MappedAsset { id, .. } => Some(
                    match choose_ui_texture(
                        views.get(id.as_str()).map(UiTextureView::state),
                        self.failed_checker.is_some(),
                    ) {
                        UiTextureChoice::Texture(view) => view,
                        UiTextureChoice::Checker => self.failed_checker.as_ref().unwrap_or(&self.placeholder),
                        UiTextureChoice::Placeholder => &self.placeholder,
                    },
                ),
                UiTexture::GlyphAtlas(id) if atlas_ready => self.atlases.view(*id),
                UiTexture::GlyphAtlas(_) => None,
                UiTexture::Solid | UiTexture::SolidTriangle => Some(&self.solid),
            };
            let Some(view) = view else {
                continue;
            };
            let point = quad.filter == UiFilter::Point;
            let premultiplied = premultiplied(&views, &quad.texture);
            let group = groups
                .entry((TextureKey::from(&quad.texture), point))
                .or_insert_with(|| {
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("UI texture"),
                        layout: &self.layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(if point {
                                    &self.point
                                } else {
                                    &self.linear
                                }),
                            },
                        ],
                    })
                });
            if let Some(last) = batches.last_mut()
                && last.group == *group
                && last.premultiplied == premultiplied
                && last.instances.end == index
            {
                last.instances.end = index + 1;
            } else {
                batches.push(Batch {
                    group: group.clone(),
                    premultiplied,
                    instances: index..index + 1,
                });
            }
        }

        let buffer = (!bytes.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("UI quad instances"),
                contents: &bytes,
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        if let Err(error) = self.gpu.check_health() {
            self.atlases.reset(list);
            return Err(error.into());
        }
        Ok(PreparedUi {
            pipelines: self.pipelines.clone(),
            overlay_end: count,
            characters: BTreeMap::new(),
            buffer,
            batches,
            size,
        })
    }
}

/// Whether `texture` is an asset the frame resolved to a premultiplied view (Q-2033).
fn premultiplied(views: &HashMap<&str, UiTextureView>, texture: &UiTexture) -> bool {
    match texture {
        UiTexture::Asset(id) | UiTexture::MappedAsset { id, .. } => {
            matches!(views.get(id.as_str()), Some(UiTextureView::Premultiplied(_)))
        }
        UiTexture::GlyphAtlas(_) | UiTexture::Solid | UiTexture::SolidTriangle => false,
    }
}

/// The quad pipelines of each use, for straight and for premultiplied images.
#[derive(Debug, Clone)]
struct QuadPipelines {
    screen: [wgpu::RenderPipeline; 2],
    character: [wgpu::RenderPipeline; 2],
}

/// The two uses of the UI quad shader.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QuadPipeline {
    /// The screen UI after the world (REN-030).
    Screen,
    /// Character UI inside the scene, after each character.
    Character,
}

fn quad_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    options: RenderOptions,
    kind: QuadPipeline,
    premultiplied: bool,
) -> wgpu::RenderPipeline {
    let blend = wgpu::BlendComponent {
        src_factor: if premultiplied {
            wgpu::BlendFactor::One
        } else {
            wgpu::BlendFactor::SrcAlpha
        },
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    };
    let label = match kind {
        QuadPipeline::Screen => "screen UI",
        QuadPipeline::Character => "character UI",
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: INSTANCE_STRIDE as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Uint32, 4 => Float32x4, 5 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: (kind == QuadPipeline::Character).then(|| wgpu::DepthStencilState {
            format: crate::passes::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: options.multisampling.sample_count(),
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fragment"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: options.color_pipeline.scene_format(),
                blend: Some(wgpu::BlendState {
                    color: blend,
                    alpha: blend,
                }),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum TextureKey<'a> {
    Asset(&'a str),
    Glyph(GlyphAtlasId),
    Solid,
}

impl<'a> From<&'a UiTexture> for TextureKey<'a> {
    fn from(texture: &'a UiTexture) -> Self {
        match texture {
            UiTexture::Asset(id) | UiTexture::MappedAsset { id, .. } => Self::Asset(id),
            UiTexture::GlyphAtlas(id) => Self::Glyph(*id),
            UiTexture::Solid | UiTexture::SolidTriangle => Self::Solid,
        }
    }
}

#[derive(Debug)]
struct Batch {
    group: wgpu::BindGroup,
    premultiplied: bool,
    instances: Range<u32>,
}

/// A frame's screen quads ready for the colour-only pass after the world (REN-030).
#[derive(Debug)]
pub struct PreparedUi {
    pipelines: QuadPipelines,
    buffer: Option<wgpu::Buffer>,
    batches: Vec<Batch>,
    overlay_end: u32,
    characters: BTreeMap<u32, Range<u32>>,
    size: PixelSize,
}

impl PreparedUi {
    /// Assign the tail of the frame's instance list to character draws.
    pub fn set_character_ranges(&mut self, characters: BTreeMap<u32, Range<u32>>) {
        if let Some(first) = characters.values().map(|range| range.start).min() {
            self.overlay_end = first;
        }
        self.characters = characters;
    }

    pub(crate) fn has_character(&self, entity: u32) -> bool {
        self.characters.contains_key(&entity)
    }

    pub(crate) fn draw_character(&self, pass: &mut wgpu::RenderPass<'_>, entity: u32) {
        if let Some(range) = self.characters.get(&entity) {
            self.draw_range(pass, &self.pipelines.character, range.clone());
        }
    }

    /// Draw after the world and any world-space UI, before the display pass.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.draw_range(pass, &self.pipelines.screen, 0..self.overlay_end);
    }

    fn draw_range(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipelines: &[wgpu::RenderPipeline; 2],
        range: Range<u32>,
    ) {
        let Some(buffer) = &self.buffer else {
            return;
        };
        pass.set_viewport(
            0.0,
            0.0,
            self.size.width as f32,
            self.size.height as f32,
            0.0,
            1.0,
        );
        pass.set_scissor_rect(0, 0, self.size.width, self.size.height);
        pass.set_vertex_buffer(0, buffer.slice(..));
        let mut bound = None;
        let start = self
            .batches
            .partition_point(|batch| batch.instances.end <= range.start);
        for batch in self
            .batches
            .iter()
            .skip(start)
            .take_while(|batch| batch.instances.start < range.end)
        {
            let instances = batch.instances.start.max(range.start)..batch.instances.end.min(range.end);
            if !instances.is_empty() {
                if bound != Some(batch.premultiplied) {
                    let [straight, premultiplied] = pipelines;
                    pass.set_pipeline(if batch.premultiplied {
                        premultiplied
                    } else {
                        straight
                    });
                    bound = Some(batch.premultiplied);
                }
                pass.set_bind_group(0, &batch.group, &[]);
                pass.draw(0..4, instances);
            }
        }
    }
}

impl OffscreenTarget {
    /// Render the scene and then its screen UI to the same off-screen image (REN-030).
    pub fn render_with_ui(
        &mut self,
        clear: wgpu::Color,
        draw_world: impl FnOnce(&mut wgpu::RenderPass<'_>),
        ui: &PreparedUi,
    ) -> Result<(), RenderError> {
        self.render(clear, |pass| {
            draw_world(pass);
            ui.draw(pass);
        })
    }
}

impl WindowRenderer {
    /// Request a frame that draws the screen UI after the scene (REN-030).
    pub fn request_frame_with_ui(
        &mut self,
        window: &WindowContext<'_>,
        clear: wgpu::Color,
        draw_world: impl FnOnce(&mut wgpu::RenderPass<'_>, FrameInfo) + Send + 'static,
        ui: PreparedUi,
    ) -> Result<bool, RenderError> {
        self.request_frame(window, clear, move |pass, info| {
            draw_world(pass, info);
            ui.draw(pass);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{UiTextureChoice, UiTextureState, choose_ui_texture};

    const MODES: [bool; 2] = [false, true];

    #[test]
    fn eng056_q1536_pending_texture_shows_placeholder_in_every_mode() {
        for developer in MODES {
            assert_eq!(
                choose_ui_texture::<&str>(Some(UiTextureState::Pending), developer),
                UiTextureChoice::Placeholder,
                "developer = {developer}"
            );
            assert_eq!(
                choose_ui_texture::<&str>(None, developer),
                UiTextureChoice::Placeholder,
                "developer = {developer}"
            );
        }
    }

    #[test]
    fn eng056_q1536_failed_texture_shows_checker_in_developer_mode_only() {
        assert_eq!(
            choose_ui_texture(Some(UiTextureState::Failed(Some("average"))), true),
            UiTextureChoice::Checker
        );
        assert_eq!(
            choose_ui_texture::<&str>(Some(UiTextureState::Failed(None)), true),
            UiTextureChoice::Checker
        );
        // Outside developer mode a failed texture shows TEX-014's placeholder: the cache's average colour when
        // known, else mid grey.
        assert_eq!(
            choose_ui_texture(Some(UiTextureState::Failed(Some("average"))), false),
            UiTextureChoice::Texture("average")
        );
        assert_eq!(
            choose_ui_texture::<&str>(Some(UiTextureState::Failed(None)), false),
            UiTextureChoice::Placeholder
        );
    }

    #[test]
    fn eng056_ready_texture_shows_itself_in_every_mode() {
        for developer in MODES {
            assert_eq!(
                choose_ui_texture(Some(UiTextureState::Ready("texture")), developer),
                UiTextureChoice::Texture("texture"),
                "developer = {developer}"
            );
        }
    }
}
