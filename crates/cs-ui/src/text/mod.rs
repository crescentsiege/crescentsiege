//! CPU text shaping, measurement and draw commands (STR-020 to STR-023, UIS-062).

pub mod atlas;
pub mod font;
pub mod markup;
pub mod measure;
pub mod raster;
pub mod shape;

use std::{
    fmt,
    sync::{Arc, Once},
};

use cs_formats::{
    font::{
        raster_settings::RasterSettings,
        roles::{Face, FontRoles},
    },
    layout::Font,
};

use crate::draw::{UiDrawList, UiFilter, UiQuad, UiTexture};

use self::{
    atlas::{Atlas, Region},
    font::{FontLayout, Fonts},
    raster::GlyphKey,
};

pub use self::{
    atlas::AtlasConfig,
    measure::{CaretPosition, TextMeasurement, TextMetrics},
    shape::{ShapedGlyph, ShapedLine},
};

/// Maximum UTF-8 bytes consumed by one text draw (UIS-062).
pub const MAX_TEXT_BYTES: usize = 2048;

/// Multiline text wrapping policy (UIS-033).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WrapMode {
    #[default]
    Plain,
    Carry,
}

/// A text resource, layout or atlas failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextError {
    MissingAsset(String),
    InvalidFace(Face),
    InvalidSize,
    InvalidPlacement,
    InvalidGlyph(u32),
    GlyphTooLarge(u32),
    InvalidAtlasConfig,
    AtlasFull,
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingAsset(asset) => write!(f, "font asset {asset:?} is missing"),
            Self::InvalidFace(face) => write!(f, "invalid font face {} in {:?}", face.index, face.asset),
            Self::InvalidSize => f.write_str("invalid text size"),
            Self::InvalidPlacement => f.write_str("invalid text position, spacing or effect"),
            Self::InvalidGlyph(glyph) => write!(f, "invalid outline for glyph {glyph}"),
            Self::GlyphTooLarge(glyph) => write!(f, "glyph {glyph} exceeds the atlas page size"),
            Self::InvalidAtlasConfig => {
                f.write_str("atlas requires at least one page with axes from 4 to 4096 texels")
            }
            Self::AtlasFull => f.write_str("glyph atlas has no space left for this frame"),
        }
    }
}

impl std::error::Error for TextError {}

/// Loaded font roles and a persistent glyph atlas for one stream of draw lists.
#[derive(Debug)]
pub struct TextEngine {
    fonts: Fonts,
    atlas: Atlas,
    // The coverage table is fixed for the lifetime of this atlas.
    capture_raster: Option<RasterSettings>,
    wrap_mode: WrapMode,
    unknown_tags: markup::UnknownTags,
    shadow_multiline_regular: bool,
    clear: bool,
}

impl TextEngine {
    /// Load the faces referenced by the profile using the supplied asset resolver.
    pub fn new(roles: FontRoles, resolve: impl FnMut(&str) -> Option<Arc<[u8]>>) -> Result<Self, TextError> {
        Self::with_atlas(roles, resolve, AtlasConfig::default())
    }

    /// Load fonts with an explicit texture budget.
    pub fn with_atlas(
        roles: FontRoles,
        resolve: impl FnMut(&str) -> Option<Arc<[u8]>>,
        config: AtlasConfig,
    ) -> Result<Self, TextError> {
        Self::with_font_assets(roles, [], resolve, config)
    }

    /// Load profile faces and provide the release's font asset IDs for the STR-026 default.
    pub fn with_font_assets<'a>(
        roles: FontRoles,
        font_assets: impl IntoIterator<Item = &'a str>,
        resolve: impl FnMut(&str) -> Option<Arc<[u8]>>,
        config: AtlasConfig,
    ) -> Result<Self, TextError> {
        Self::with_font_assets_and_capture_raster(roles, font_assets, resolve, config, None)
    }

    /// Load profile and override faces for a comparison with optional capture raster settings.
    pub fn with_font_assets_and_capture_raster<'a>(
        roles: FontRoles,
        font_assets: impl IntoIterator<Item = &'a str>,
        resolve: impl FnMut(&str) -> Option<Arc<[u8]>>,
        config: AtlasConfig,
        capture_raster: Option<RasterSettings>,
    ) -> Result<Self, TextError> {
        let atlas = Atlas::new(config)?;
        let fonts = Fonts::load(roles, font_assets.into_iter().min(), resolve)?;
        Ok(Self {
            fonts,
            atlas,
            capture_raster,
            wrap_mode: WrapMode::default(),
            unknown_tags: markup::UnknownTags::default(),
            shadow_multiline_regular: false,
            clear: false,
        })
    }

    /// Select the profile's wrapping policy for multiline controls.
    #[must_use]
    pub fn with_wrap_mode(mut self, wrap_mode: WrapMode) -> Self {
        self.wrap_mode = wrap_mode;
        self
    }

    #[must_use]
    pub fn with_control_text_options(
        mut self,
        unknown_tags: markup::UnknownTags,
        shadow_multiline_regular: bool,
    ) -> Self {
        self.unknown_tags = unknown_tags;
        self.shadow_multiline_regular = shadow_multiline_regular;
        self
    }

    /// Height of each renderer line, before line spacing.
    pub fn line_feed_height(&self, font: &Font, scale: f32) -> f32 {
        self.fonts
            .layout(font, scale)
            .ok()
            .flatten()
            .map_or(0.0, |layout| layout.line_feed_height() as f32)
    }

    /// Measure the height of unwrapped text, including spacing after each renderer line.
    pub fn text_height(&self, font: &Font, scale: f32, text: &str, line_spacing: f32) -> f32 {
        let line_count = bounded_text(text).split('\n').count();
        line_count as f32 * (self.line_feed_height(font, scale) + line_spacing)
    }

    /// Shape the first line, with the same UTF-8 limit and advances as drawing.
    pub fn shape_line(&self, font: &Font, scale: f32, text: &str) -> Result<ShapedLine, TextError> {
        let Some(layout) = self.fonts.layout(font, scale)? else {
            log_missing_default_font();
            return Ok(ShapedLine {
                glyphs: Vec::new(),
                measurement: TextMeasurement::default(),
            });
        };
        let text = bounded_text(text);
        let line = text.split_once('\n').map_or(text, |(line, _)| line);
        shape::line(
            &self.fonts,
            &layout,
            line.strip_suffix('\r').unwrap_or(line),
            self.capture_raster.as_ref(),
        )
    }

    /// Start building a fresh frame with this text engine's glyph atlas.
    pub fn begin_frame<'a>(&'a mut self, list: &'a mut UiDrawList) -> TextFrame<'a> {
        let deferred = self.atlas.begin_frame(std::mem::take(&mut self.clear), list);
        for key in deferred {
            if let Some(face) = self.fonts.face(key.face) {
                let _ = self.atlas.get_or_insert(key, list, |limit| {
                    raster::glyph(face, key, limit, self.capture_raster.as_ref())
                });
            }
        }
        self.continue_frame(list)
    }

    pub(crate) fn continue_frame<'a>(&'a mut self, list: &'a mut UiDrawList) -> TextFrame<'a> {
        self.atlas.ensure_snapshot(list);
        TextFrame {
            engine: self,
            list,
            text_lines: None,
        }
    }

    /// Drop the cached atlas at the start of the next frame (SET-054).
    pub fn clear_glyphs(&mut self) {
        self.clear = true;
    }

    /// Load other faces for the same roles' fonts, and drop the cached atlas at the start of the next frame, so the
    /// next draw uses them. A failure keeps the faces loaded before.
    pub fn reload_fonts<'a>(
        &mut self,
        roles: FontRoles,
        font_assets: impl IntoIterator<Item = &'a str>,
        resolve: impl FnMut(&str) -> Option<Arc<[u8]>>,
    ) -> Result<(), TextError> {
        self.fonts = Fonts::load(roles, font_assets.into_iter().min(), resolve)?;
        self.clear = true;
        Ok(())
    }
}

/// Options for one draw. Coordinates and spacing are in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextDraw {
    pub origin: [f32; 2],
    pub line_spacing: f32,
    pub colour: u32,
    /// Add the two black UIS-033 shadow copies.
    pub drop_shadow: bool,
    /// Replace authored effects with black copies at the given pixel offsets.
    pub effect_offsets: Option<&'static [[f32; 2]]>,
}

impl Default for TextDraw {
    fn default() -> Self {
        Self {
            origin: [0.0, 0.0],
            line_spacing: 0.0,
            colour: 0xffff_ffff,
            drop_shadow: false,
            effect_offsets: None,
        }
    }
}

/// Appends text to a frame and keeps its atlas rectangles live until the next frame.
#[derive(Debug)]
pub struct TextFrame<'a> {
    engine: &'a mut TextEngine,
    list: &'a mut UiDrawList,
    pub(crate) text_lines: Option<&'a mut Vec<crate::controls::DrawnTextLine>>,
}

impl TextFrame<'_> {
    /// Append other UI primitives in draw order.
    pub fn draw_list(&mut self) -> &mut UiDrawList {
        self.list
    }

    /// Measured cell height and renderer line feed height, before extra spacing.
    pub(crate) fn line_heights(&self, font: &Font, scale: f32) -> [f32; 2] {
        match self.engine.fonts.layout(font, scale) {
            Ok(Some(layout)) => [layout.cell.height() as f32, layout.line_feed_height() as f32],
            Ok(None) => {
                log_missing_default_font();
                [0.0; 2]
            }
            Err(_) => [0.0; 2],
        }
    }

    /// Draw text as authored by a layout. Alignment, wrapping and clipping belong to the caller.
    pub fn draw(&mut self, font: &Font, scale: f32, text: &str, options: TextDraw) -> Result<(), TextError> {
        self.draw_font(font, scale, text, (options, false, None))
            .map(|_| ())
    }

    /// Draw with caller-specified black copies behind the fill, in place of font-role effects.
    pub fn draw_with_copies(
        &mut self,
        font: &Font,
        scale: f32,
        text: &str,
        options: TextDraw,
        copies: &[[f32; 2]],
    ) -> Result<(), TextError> {
        self.draw_font(font, scale, text, (options, false, Some(copies)))
            .map(|_| ())
    }

    /// Append a control span and return the number of shadow and outline quads.
    pub(crate) fn draw_control(
        &mut self,
        font: &Font,
        scale: f32,
        text: &str,
        options: TextDraw,
    ) -> Result<[usize; 2], TextError> {
        self.draw_font(font, scale, text, (options, true, None))
    }

    fn draw_font(
        &mut self,
        font: &Font,
        scale: f32,
        text: &str,
        options: DrawEffects<'_>,
    ) -> Result<[usize; 2], TextError> {
        let Some(layout) = self.engine.fonts.layout(font, scale)? else {
            log_missing_default_font();
            return Ok([0, 0]);
        };
        draw_text(
            &self.engine.fonts,
            &mut self.engine.atlas,
            self.list,
            &layout,
            text,
            options,
            self.engine.capture_raster.as_ref(),
        )
    }

    /// Draw with the role's authored point size and regular style.
    pub fn draw_role(
        &mut self,
        role: &str,
        scale: f32,
        text: &str,
        options: TextDraw,
    ) -> Result<(), TextError> {
        let Some(layout) = self.engine.fonts.role_layout(role, scale)? else {
            log_missing_default_font();
            return Ok(());
        };
        draw_text(
            &self.engine.fonts,
            &mut self.engine.atlas,
            self.list,
            &layout,
            text,
            (options, false, None),
            self.engine.capture_raster.as_ref(),
        )
        .map(|_| ())
    }
}

fn log_oversized_glyph() {
    static WARN: Once = Once::new();
    WARN.call_once(|| tracing::warn!("glyph exceeds the atlas page size"));
}

fn log_missing_default_font() {
    static WARN: Once = Once::new();
    WARN.call_once(|| tracing::warn!("text has no default font and will not be drawn"));
}

// Round down to a UTF-8 boundary. Slice before splitting lines so the limit applies
// to one draw, including line feeds.
fn bounded_text(text: &str) -> &str {
    let end = text.floor_char_boundary(MAX_TEXT_BYTES.min(text.len()));
    text.get(..end).unwrap_or_default()
}

type DrawEffects<'a> = (TextDraw, bool, Option<&'a [[f32; 2]]>);

fn draw_text(
    fonts: &Fonts,
    atlas: &mut Atlas,
    list: &mut UiDrawList,
    layout: &FontLayout<'_>,
    text: &str,
    options: DrawEffects<'_>,
    raster: Option<&RasterSettings>,
) -> Result<[usize; 2], TextError> {
    let pinned = atlas.pin_count();
    let result = append_glyphs(fonts, atlas, list, layout, text, options, raster);
    if result.is_err() {
        atlas.release_pins(pinned);
    }
    result
}

fn append_glyphs(
    fonts: &Fonts,
    atlas: &mut Atlas,
    list: &mut UiDrawList,
    layout: &FontLayout<'_>,
    text: &str,
    (options, control, copies): DrawEffects<'_>,
    raster: Option<&RasterSettings>,
) -> Result<[usize; 2], TextError> {
    let [left, top] = options.origin;
    if !left.is_finite() || !top.is_finite() || !options.line_spacing.is_finite() {
        return Err(TextError::InvalidPlacement);
    }
    let outline = layout.role.outline;
    let mut fills = Vec::new();
    let mut outlines = Vec::new();
    let mut shadows = Vec::new();
    let [alpha, ..] = options.colour.to_be_bytes();
    let mode = layout.role.mode;
    let cell_height = layout.cell.height();
    let line_advance = layout.line_feed_height() + f64::from(options.line_spacing);
    for (line_no, text) in bounded_text(text).split('\n').enumerate() {
        let top = (f64::from(top) + line_no as f64 * line_advance) as f32;
        let line = shape::line(fonts, layout, text.strip_suffix('\r').unwrap_or(text), raster)?;
        for glyph in &line.glyphs {
            let [x, y] = glyph.position;
            let position = [left + x, top + y];
            let cell = layout.role.clip_to_cell.then(|| {
                let pen = left + glyph.pen_x;
                [pen, top, pen + glyph.advance, top + cell_height as f32]
            });
            let mut quad = |offset: [f32; 2], width, colour| {
                let [x, y] = offset;
                let [left, top] = position;
                let at = [left + x, top + y];
                if at
                    .iter()
                    .any(|axis| !axis.is_finite() || axis.abs() > i32::MAX as f32)
                {
                    return Err(TextError::InvalidPlacement);
                }
                let (key, origin) = GlyphKey::at(glyph, at, mode, width, raster);
                let face = fonts.face(key.face).ok_or(TextError::InvalidGlyph(key.glyph))?;
                let region =
                    match atlas.get_or_insert(key, list, |limit| raster::glyph(face, key, limit, raster)) {
                        Ok(region) => region,
                        Err(TextError::AtlasFull) => {
                            atlas.defer(key);
                            return Ok(None);
                        }
                        Err(TextError::GlyphTooLarge(_)) => {
                            log_oversized_glyph();
                            return Ok(None);
                        }
                        Err(error) => return Err(error),
                    };
                let cell = cell.map(|rect| {
                    if copies.is_some() || options.effect_offsets.is_some() || options.drop_shadow {
                        let [left, top, right, bottom] = rect;
                        [left + x, top + y, right + x, bottom + y]
                    } else {
                        rect
                    }
                });
                Ok(region.and_then(|region| glyph_quad(region, origin, colour, cell)))
            };
            fills.extend(quad([0.0, 0.0], 0, options.colour)?);
            if let Some(offsets) = copies.or(options.effect_offsets) {
                for &offset in offsets {
                    shadows.extend(quad(offset, 0, u32::from(alpha) << 24)?);
                }
            } else {
                if options.drop_shadow {
                    for offset in [[1.0, 1.0], [2.0, 2.0]] {
                        shadows.extend(quad(offset, 0, u32::from(alpha) << 24)?);
                    }
                }
                if let Some(shadow) = layout.role.shadow {
                    let colour = effect_colour(shadow.colour, alpha);
                    let classic_offsets = [[-1.0, -1.0], [1.0, 1.0]];
                    let role_offset = [shadow.offset.map(f32::from)];
                    let offsets: &[[f32; 2]] = if control { &classic_offsets } else { &role_offset };
                    for &offset in offsets {
                        shadows.extend(quad(offset, 0, colour)?);
                    }
                }
                if let Some(outline) = outline {
                    outlines.extend(quad(
                        [0.0, 0.0],
                        outline.width,
                        effect_colour(outline.colour, alpha),
                    )?);
                }
            }
        }
    }
    let layers = [shadows.len(), outlines.len()];
    list.quads.extend(shadows);
    list.quads.extend(outlines);
    list.quads.extend(fills);
    Ok(layers)
}

fn effect_colour(colour: u32, text_alpha: u8) -> u32 {
    let [alpha, red, green, blue] = colour.to_be_bytes();
    let alpha = (u16::from(text_alpha) * u16::from(alpha) + 127) / 255;
    u32::from_be_bytes([alpha as u8, red, green, blue])
}

fn glyph_quad(region: Region, [left, top]: [f32; 2], colour: u32, cell: Option<[f32; 4]>) -> Option<UiQuad> {
    let [dx, dy] = region.bearing;
    let [left, top] = [left + dx as f32, top + dy as f32];
    let [x, y] = region.texel;
    let [w, h] = region.size;
    let rect = [left, top, left + w as f32, top + h as f32];
    let mut uv = [x as f32, y as f32, (x + w) as f32, (y + h) as f32];
    let clipped = if let Some([x0, y0, x1, y1]) = cell {
        let [left, top, right, bottom] = rect;
        let clipped = [left.max(x0), top.max(y0), right.min(x1), bottom.min(y1)];
        let [left, top, right, bottom] = clipped;
        if left >= right || top >= bottom {
            return None;
        }
        for ((uv, clipped), original) in uv.iter_mut().zip(clipped).zip(rect) {
            *uv += clipped - original;
        }
        clipped
    } else {
        rect
    };
    Some(UiQuad {
        texture: UiTexture::GlyphAtlas(region.atlas),
        rect: clipped,
        uv,
        colour,
        // Fractional placement for smooth text is encoded in the mask.
        filter: UiFilter::Point,
    })
}
