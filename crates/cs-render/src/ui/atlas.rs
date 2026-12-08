use std::collections::HashMap;

use cs_platform::window::PixelSize;
use cs_ui::draw::{GlyphAtlasId, GlyphAtlasSnapshot, GlyphAtlasUpdate, UiDrawList};

use crate::GpuDevice;
use crate::colour::extent;

use super::UiError;

#[derive(Debug)]
struct Page {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Page {
    fn new(gpu: &GpuDevice, [width, height]: [u32; 2]) -> Self {
        let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("glyph coverage atlas"),
            size: extent(PixelSize::new(width, height)),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        Self { texture, view }
    }

    fn write(&self, gpu: &GpuDevice, [x, y]: [u32; 2], [width, height]: [u32; 2], coverage: &[u8]) {
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d { x, y, z: 0 },
                ..self.texture.as_image_copy()
            },
            coverage,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width),
                rows_per_image: Some(height),
            },
            extent(PixelSize::new(width, height)),
        );
    }
}

#[derive(Debug, Default)]
pub(super) struct GlyphAtlases {
    pages: HashMap<GlyphAtlasId, Page>,
    applied: Option<GlyphAtlasSnapshot>,
}

impl GlyphAtlases {
    pub(super) fn view(&self, id: GlyphAtlasId) -> Option<&wgpu::TextureView> {
        self.pages.get(&id).map(|page| &page.view)
    }

    pub(super) fn reset(&mut self, list: &UiDrawList) {
        if let Some(snapshot) = &list.glyph_atlas_snapshot {
            snapshot.request_reset();
        }
        if let Some(snapshot) = self.applied.take() {
            snapshot.request_reset();
        }
        self.pages.clear();
    }

    /// Apply writes independently of whether any of the frame's quads can be drawn.
    pub(super) fn synchronize(&mut self, gpu: &GpuDevice, list: &UiDrawList) -> bool {
        let snapshot = list.glyph_atlas_snapshot.as_ref();
        let (checkpoint, pending);
        let updates = if let Some(snapshot) = snapshot {
            if snapshot.needs_reset() {
                return false;
            }
            let after = self
                .applied
                .as_ref()
                .filter(|applied| applied.same_stream(snapshot))
                .map(GlyphAtlasSnapshot::version);
            if after == Some(snapshot.version()) {
                return true;
            }
            if after.is_some_and(|version| version > snapshot.version()) {
                // The atlas may already have reused the texels referenced by these quads.
                return false;
            }
            (checkpoint, pending) = snapshot.pending(after);
            if checkpoint.is_some() {
                self.pages.clear();
            }
            &pending
        } else {
            checkpoint = None;
            &list.glyph_atlas_updates
        };
        let restore = checkpoint.as_deref().unwrap_or_default();
        let stream = restore.iter().chain(updates);
        if let Err(error) = self.validate(gpu, stream.clone()) {
            tracing::warn!(%error, "resetting glyph atlas");
            self.reset(list);
            return false;
        }
        if stream.clone().next().is_some() {
            let device = gpu.device();
            let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
            let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
            self.apply_updates(gpu, stream);
            gpu.queue().submit([]);
            let errors = [validation.pop(), internal.pop(), memory.pop()];
            let mut failed = gpu.check_health().is_err();
            for error in errors.into_iter().filter_map(pollster::block_on) {
                tracing::warn!(%error, "resetting glyph atlas");
                failed = true;
            }
            if failed {
                self.reset(list);
                return false;
            }
        }
        if let Some(snapshot) = snapshot {
            snapshot.acknowledge();
            self.applied = Some(snapshot.clone());
        } else if !updates.is_empty() {
            self.applied = None;
        }
        true
    }

    fn validate<'a>(
        &self,
        gpu: &GpuDevice,
        updates: impl Iterator<Item = &'a GlyphAtlasUpdate>,
    ) -> Result<(), UiError> {
        let max = gpu.device().limits().max_texture_dimension_2d;
        let mut sizes: HashMap<_, _> = self
            .pages
            .iter()
            .map(|(&id, page)| (id, [page.texture.width(), page.texture.height()]))
            .collect();
        for update in updates {
            match *update {
                GlyphAtlasUpdate::Create { atlas, size } => {
                    validate_size(atlas, size, max)?;
                    if sizes.insert(atlas, size).is_some() {
                        return Err(UiError::Atlas {
                            atlas,
                            reason: "page already exists",
                        });
                    }
                }
                GlyphAtlasUpdate::Upload {
                    atlas,
                    origin: [x, y],
                    size: [width, height],
                    ref coverage,
                } => {
                    let Some(&[page_width, page_height]) = sizes.get(&atlas) else {
                        return Err(UiError::Atlas {
                            atlas,
                            reason: "upload refers to a missing page",
                        });
                    };
                    if width == 0
                        || height == 0
                        || x > page_width
                        || y > page_height
                        || width > page_width - x
                        || height > page_height - y
                        || u64::from(width) * u64::from(height) != coverage.len() as u64
                    {
                        return Err(UiError::Atlas {
                            atlas,
                            reason: "invalid upload bounds or coverage length",
                        });
                    }
                }
                GlyphAtlasUpdate::Remove { atlas } => {
                    sizes.remove(&atlas);
                }
            }
        }
        Ok(())
    }

    fn apply_updates<'a>(&mut self, gpu: &GpuDevice, updates: impl Iterator<Item = &'a GlyphAtlasUpdate>) {
        for update in updates {
            match *update {
                GlyphAtlasUpdate::Create { atlas, size } => {
                    self.pages.insert(atlas, Page::new(gpu, size));
                }
                GlyphAtlasUpdate::Upload {
                    atlas,
                    origin,
                    size,
                    ref coverage,
                } => {
                    if let Some(page) = self.pages.get(&atlas) {
                        page.write(gpu, origin, size, coverage);
                    }
                }
                GlyphAtlasUpdate::Remove { atlas } => {
                    self.pages.remove(&atlas);
                }
            }
        }
    }
}

fn validate_size(atlas: GlyphAtlasId, size: [u32; 2], max: u32) -> Result<(), UiError> {
    if size.iter().any(|side| !(1..=max).contains(side)) {
        return Err(UiError::Atlas {
            atlas,
            reason: "invalid page dimensions",
        });
    }
    Ok(())
}
