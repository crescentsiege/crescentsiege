//! Deterministic grayscale and monochrome glyph masks (STR-022).

use std::collections::VecDeque;

use ab_glyph_rasterizer::{Point, Rasterizer, point};
use cs_formats::font::{
    raster_settings::{Hinting, Pen, RasterSettings},
    roles::Mode,
};
use read_fonts::TableProvider;
use skrifa::{
    GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlineGlyphFormat, OutlinePen, SmoothMode,
    },
};

use super::{TextError, font::FontFace, shape::ShapedGlyph};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct GlyphKey {
    pub face: usize,
    pub glyph: u32,
    scale: u64,
    slant: bool,
    crisp: bool,
    hinting: Hinting,
    phase: [u8; 2],
    bold_width: u32,
    outline: u8,
}

impl GlyphKey {
    pub fn at(
        glyph: &ShapedGlyph,
        position: [f32; 2],
        mode: Mode,
        outline: u8,
        raster: Option<&RasterSettings>,
    ) -> (Self, [f32; 2]) {
        let crisp = mode == Mode::Crisp;
        let whole = crisp || raster.is_some_and(|raster| raster.pen == Pen::Whole);
        let snapped = position.map(|axis| {
            if whole {
                axis.round()
            } else {
                (axis * 4.0).round() / 4.0
            }
        });
        let origin = snapped.map(f32::floor);
        let [x, y] = snapped;
        let [left, top] = origin;
        let key = Self {
            face: glyph.selection.face,
            glyph: glyph.glyph_id,
            scale: glyph.scale.pixels(1.0).to_bits(),
            slant: glyph.selection.slant,
            crisp,
            hinting: raster.map_or(Hinting::None, |raster| raster.hinting),
            phase: [((x - left) * 4.0) as u8, ((y - top) * 4.0) as u8],
            bold_width: glyph.bold_width,
            outline,
        };
        (key, origin)
    }
}

#[derive(Debug)]
pub(super) struct Bitmap {
    /// Baseline-relative origin, including the transparent one-texel gutter.
    pub origin: [i32; 2],
    pub size: [u32; 2],
    pub coverage: Vec<u8>,
}

pub(super) fn glyph(
    face: &FontFace,
    key: GlyphKey,
    limit: [u32; 2],
    raster: Option<&RasterSettings>,
) -> Result<Option<Bitmap>, TextError> {
    let font = face.open()?;
    let outlines = font.outline_glyphs();
    let Some(glyph) = outlines.get(GlyphId::new(key.glyph)) else {
        return Ok(None);
    };
    let mut path = Path::new(key);
    let location = LocationRef::default();
    let hinter;
    let settings = if key.hinting == Hinting::TruetypeV40 && glyph.format() == OutlineGlyphFormat::Glyf {
        let head = font.head().map_err(|_| TextError::InvalidGlyph(key.glyph))?;
        let units_per_em = f64::from(head.units_per_em());
        let ppem = (path.scale * units_per_em).round();
        // The hinter stores the font-unit to 26.6 pixel scale in signed 16.16.
        if ppem > f64::from(u16::MAX) || ppem >= units_per_em * 512.0 {
            return Err(TextError::GlyphTooLarge(key.glyph));
        }
        hinter = HintingInstance::new(
            &outlines,
            Size::new(ppem as f32),
            location,
            HintingOptions {
                engine: Engine::Interpreter,
                target: SmoothMode::Normal.into(),
            },
        )
        .map_err(|_| TextError::InvalidGlyph(key.glyph))?;
        // The interpreter emits pixel coordinates. Slant and pen phase still apply.
        path.scale = 1.0;
        DrawSettings::hinted(&hinter, false)
    } else {
        DrawSettings::unhinted(Size::unscaled(), location)
    };
    glyph
        .draw(settings, &mut path)
        .map_err(|_| TextError::InvalidGlyph(key.glyph))?;
    if path.segments.is_empty() {
        return Ok(None);
    }

    let [min_x, min_y, max_x, max_y] = path.bounds;
    let padding = usize::from(key.outline) + 1;
    let pad = padding as f32;
    let [x, y] = [min_x.floor() - pad, min_y.floor() - pad];
    let [width, height] = [
        max_x.ceil() + pad + key.bold_width as f32 - x,
        max_y.ceil() + pad - y,
    ];
    let [max_w, max_h] = limit;
    if !path.valid
        || !width.is_finite()
        || !height.is_finite()
        || width < 2.0
        || height < 2.0
        || width > max_w as f32
        || height > max_h as f32
        || x < i32::MIN as f32
        || y < i32::MIN as f32
        || x >= i32::MAX as f32
        || y >= i32::MAX as f32
    {
        return Err(TextError::GlyphTooLarge(key.glyph));
    }
    let (width, height) = (width as usize, height as usize);
    let mut rasterizer = Rasterizer::new(width, height);
    let translate = |p: Point| point(p.x - x, p.y - y);
    for segment in path.segments {
        match segment {
            Segment::Line([p, q]) => rasterizer.draw_line(translate(p), translate(q)),
            Segment::Quad([p, q, r]) => rasterizer.draw_quad(translate(p), translate(q), translate(r)),
            Segment::Cubic([p, q, r, s]) => {
                rasterizer.draw_cubic(translate(p), translate(q), translate(r), translate(s));
            }
        }
    }

    let mut coverage = Vec::with_capacity(width * height);
    rasterizer.for_each_pixel(|_, alpha| {
        let alpha = if key.crisp {
            if alpha >= 0.5 { 255 } else { 0 }
        } else {
            (alpha.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        coverage.push(alpha);
    });
    if key.bold_width > 0 {
        let mut row = vec![0; width];
        let mut window = VecDeque::new();
        for coverage in coverage.chunks_exact_mut(width) {
            maximum(
                coverage.iter().copied(),
                row.iter_mut(),
                key.bold_width as usize,
                0,
                &mut window,
            );
            coverage.copy_from_slice(&row);
        }
    }
    if let Some(raster) = raster {
        // Map the fill area, leaving the atlas gutter and outline padding
        // transparent. The outline pass derives its alpha from this fill.
        let fill_height = height.saturating_sub(2 * padding);
        let fill_width = width.saturating_sub(2 * padding);
        for row in coverage.chunks_exact_mut(width).skip(padding).take(fill_height) {
            for alpha in row.iter_mut().skip(padding).take(fill_width) {
                *alpha = raster.alpha(*alpha);
            }
        }
    }
    if coverage.iter().all(|&alpha| alpha == 0) {
        return Ok(None);
    }
    if key.outline > 0 {
        let expanded = dilate(&coverage, width, key.outline as usize);
        for (fill, expanded) in coverage.iter_mut().zip(expanded) {
            // Solve fill + outline * (1 - fill) = expanded. Fully covered
            // texels can leave the outline layer empty.
            let edge = u16::from(expanded.saturating_sub(*fill));
            let uncovered = u16::from(255 - *fill);
            *fill = (edge * 255).checked_div(uncovered).unwrap_or_default() as u8;
        }
    }
    Ok(Some(Bitmap {
        origin: [x as i32, y as i32],
        size: [width as u32, height as u32],
        coverage,
    }))
}

// A square maximum filter, separable into one pass per axis. The deque holds
// the remaining candidates for the maximum as the window moves along a line.
fn dilate(mask: &[u8], width: usize, radius: usize) -> Vec<u8> {
    let mut rows = vec![0; mask.len()];
    let mut result = vec![0; mask.len()];
    let mut window = VecDeque::<(usize, u8)>::new();
    for (row, dst) in mask.chunks_exact(width).zip(rows.chunks_exact_mut(width)) {
        maximum(row.iter().copied(), dst.iter_mut(), radius, radius, &mut window);
    }
    for x in 0..width {
        maximum(
            rows.iter().skip(x).step_by(width).copied(),
            result.iter_mut().skip(x).step_by(width),
            radius,
            radius,
            &mut window,
        );
    }
    result
}

fn maximum<'a>(
    source: impl Iterator<Item = u8>,
    target: impl Iterator<Item = &'a mut u8>,
    behind: usize,
    ahead: usize,
    window: &mut VecDeque<(usize, u8)>,
) {
    window.clear();
    let mut source = source.enumerate().peekable();
    for (i, output) in target.enumerate() {
        while let Some((j, value)) = source.next_if(|&(j, _)| j <= i + ahead) {
            while window.back().is_some_and(|&(_, back)| back <= value) {
                window.pop_back();
            }
            window.push_back((j, value));
        }
        while window.front().is_some_and(|&(j, _)| j + behind < i) {
            window.pop_front();
        }
        *output = window.front().map_or(0, |&(_, value)| value);
    }
}

enum Segment {
    Line([Point; 2]),
    Quad([Point; 3]),
    Cubic([Point; 4]),
}

struct Path {
    segments: Vec<Segment>,
    bounds: [f32; 4],
    current: Point,
    start: Point,
    phase: [u8; 2],
    scale: f64,
    slant: f64,
    valid: bool,
}

impl Path {
    fn new(key: GlyphKey) -> Self {
        Self {
            segments: Vec::new(),
            bounds: [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
            current: point(0.0, 0.0),
            start: point(0.0, 0.0),
            phase: key.phase,
            scale: f64::from_bits(key.scale),
            slant: if key.slant { 0.2126 } else { 0.0 },
            valid: true,
        }
    }

    fn point(&mut self, x: f32, y: f32) -> Point {
        let [phase_x, phase_y] = self.phase.map(|v| f64::from(v) / 4.0);
        let x = ((f64::from(x) + f64::from(y) * self.slant) * self.scale + phase_x) as f32;
        let y = (phase_y - f64::from(y) * self.scale) as f32;
        self.valid &= x.is_finite() && y.is_finite();
        let [left, top, right, bottom] = self.bounds;
        self.bounds = [left.min(x), top.min(y), right.max(x), bottom.max(y)];
        point(x, y)
    }
}

impl OutlinePen for Path {
    fn move_to(&mut self, x: f32, y: f32) {
        self.current = self.point(x, y);
        self.start = self.current;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let end = self.point(x, y);
        self.segments.push(Segment::Line([self.current, end]));
        self.current = end;
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let control = self.point(cx, cy);
        let end = self.point(x, y);
        self.segments.push(Segment::Quad([self.current, control, end]));
        self.current = end;
    }

    fn curve_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        let first = self.point(c1x, c1y);
        let second = self.point(c2x, c2y);
        let end = self.point(x, y);
        self.segments
            .push(Segment::Cubic([self.current, first, second, end]));
        self.current = end;
    }

    fn close(&mut self) {
        if self.current != self.start {
            self.segments.push(Segment::Line([self.current, self.start]));
            self.current = self.start;
        }
    }
}
