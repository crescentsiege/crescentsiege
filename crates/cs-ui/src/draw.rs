//! CPU draw commands and glyph atlas changes (UIS-060, STR-023, ENG-014).

use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex, PoisonError},
};

/// Draw commands in back-to-front order and the atlas changes to apply before drawing (UIS-060, STR-023).
#[derive(Debug, Clone, Default)]
pub struct UiDrawList {
    pub quads: Vec<UiQuad>,
    pub glyph_atlas_updates: Vec<GlyphAtlasUpdate>,
    /// Backing pages for a renderer that missed updates from this text engine.
    pub glyph_atlas_snapshot: Option<GlyphAtlasSnapshot>,
}

impl PartialEq for UiDrawList {
    fn eq(&self, other: &Self) -> bool {
        // The snapshot carries renderer recovery state. Compare the commands emitted by the draw.
        self.quads == other.quads && self.glyph_atlas_updates == other.glyph_atlas_updates
    }
}

/// One coloured screen-space primitive (UIS-060, LAY-022, LAY-051).
#[derive(Debug, Clone, PartialEq)]
pub struct UiQuad {
    pub texture: UiTexture,
    /// Left, top, right, bottom in physical window pixels.
    pub rect: [f32; 4],
    /// Left, top, right, bottom in texels for ordinary images.
    pub uv: [f32; 4],
    /// Packed ARGB.
    pub colour: u32,
    pub filter: UiFilter,
}

/// The image, glyph atlas or solid geometry used by a draw command (LAY-022, STR-023, UIS-034).
#[derive(Debug, Clone, PartialEq)]
pub enum UiTexture {
    Asset(String),
    /// A texture using normalized UVs, rotated clockwise around the quad centre.
    MappedAsset {
        id: String,
        angle: f32,
    },
    /// A solid triangle. The first two points are in rect and the third in uv.
    SolidTriangle,
    GlyphAtlas(GlyphAtlasId),
    Solid,
}

impl UiTexture {
    pub fn asset_id(&self) -> Option<&str> {
        match self {
            Self::Asset(id) | Self::MappedAsset { id, .. } => Some(id),
            _ => None,
        }
    }
}

/// UI texture sampling filter (LAY-051).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiFilter {
    Point,
    Linear,
}

/// An atlas texture identity shared by the text engine and renderer (STR-023).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphAtlasId(pub u32);

/// An ordered glyph texture change (STR-023).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlyphAtlasUpdate {
    Create {
        atlas: GlyphAtlasId,
        size: [u32; 2],
    },
    Upload {
        atlas: GlyphAtlasId,
        origin: [u32; 2],
        size: [u32; 2],
        /// One byte of coverage per texel, tightly packed in top-to-bottom row order.
        coverage: Vec<u8>,
    },
    Remove {
        atlas: GlyphAtlasId,
    },
}

/// Pending atlas writes and a recovery checkpoint shared by the text engine and renderer.
#[derive(Debug, Default)]
pub(crate) struct GlyphAtlasStream {
    pub base: u64,
    pub updates: VecDeque<GlyphAtlasUpdate>,
    pub pages: Vec<GlyphAtlasPage>,
    pub reset: bool,
}

/// Live pages and the stream position immediately before the quads in a draw list.
#[derive(Debug, Clone)]
pub struct GlyphAtlasSnapshot {
    pub(crate) stream: Arc<Mutex<GlyphAtlasStream>>,
    pub(crate) version: u64,
    pub(crate) pages: Vec<GlyphAtlasPage>,
}

impl GlyphAtlasSnapshot {
    pub fn same_stream(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.stream, &other.stream)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn needs_reset(&self) -> bool {
        self.stream.lock().unwrap_or_else(PoisonError::into_inner).reset
    }

    pub fn request_reset(&self) {
        self.stream.lock().unwrap_or_else(PoisonError::into_inner).reset = true;
    }

    /// Return the acknowledged checkpoint and the ordered writes through this frame.
    pub fn pending(&self, after: Option<u64>) -> (Option<Vec<GlyphAtlasUpdate>>, Vec<GlyphAtlasUpdate>) {
        let stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        let restore = after.is_none_or(|version| version < stream.base);
        let checkpoint = restore.then(|| {
            let pages = if self.version < stream.base {
                &self.pages
            } else {
                &stream.pages
            };
            pages
                .iter()
                .flat_map(|page| {
                    [
                        GlyphAtlasUpdate::Create {
                            atlas: page.atlas,
                            size: page.size,
                        },
                        GlyphAtlasUpdate::Upload {
                            atlas: page.atlas,
                            origin: [0, 0],
                            size: page.size,
                            coverage: page.coverage.to_vec(),
                        },
                    ]
                })
                .collect()
        });
        let first = after.unwrap_or(stream.base).saturating_sub(stream.base) as usize;
        let end = self.version.saturating_sub(stream.base) as usize;
        let updates = stream.updates.iter().take(end).skip(first).cloned().collect();
        (checkpoint, updates)
    }

    /// Move the recovery checkpoint after the GPU accepts this frame's writes.
    pub fn acknowledge(&self) {
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        if self.version > stream.base {
            let count = (self.version - stream.base) as usize;
            stream.updates.drain(..count);
            stream.base = self.version;
            stream.pages.clone_from(&self.pages);
        }
    }
}

#[derive(Clone)]
pub(crate) struct GlyphAtlasPage {
    pub atlas: GlyphAtlasId,
    pub size: [u32; 2],
    pub coverage: Arc<[u8]>,
}

impl fmt::Debug for GlyphAtlasPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlyphAtlasPage")
            .field("atlas", &self.atlas)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Fixed UI pass state (UIS-060). Colours and alpha are modulated by the vertex colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiDrawState {
    pub depth_test: bool,
    pub fog: bool,
    pub source_blend: UiBlendFactor,
    pub destination_blend: UiBlendFactor,
    pub texture_times_vertex_colour: bool,
    pub pixel_centres_match_texel_centres_at_scale_one: bool,
    pub mipmaps: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiBlendFactor {
    SourceAlpha,
    InverseSourceAlpha,
}

impl UiDrawList {
    /// State for every command in this list. Filtering is set independently on each quad.
    #[must_use]
    pub const fn state(&self) -> UiDrawState {
        UiDrawState {
            depth_test: false,
            fog: false,
            source_blend: UiBlendFactor::SourceAlpha,
            destination_blend: UiBlendFactor::InverseSourceAlpha,
            texture_times_vertex_colour: true,
            pixel_centres_match_texel_centres_at_scale_one: true,
            mipmaps: false,
        }
    }
}
