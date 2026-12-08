//! Visual runs, script itemisation and horizontal shaping (STR-021).

use std::ops::Range;

use cs_formats::font::{
    raster_settings::{Advance, Hinting, RasterSettings},
    roles::Shaping,
};
use harfrust::{BufferFlags, Direction, Feature, ShapeOptions, Tag, UnicodeBuffer};
use read_fonts::FontRef;
use skrifa::{
    GlyphId, MetadataProvider,
    charmap::Charmap,
    instance::{LocationRef, Size},
};
use unicode_bidi::ParagraphBidiInfo;
use unicode_script::{Script, ScriptExtension, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

use super::{
    CaretPosition, TextError, TextMeasurement,
    font::{FontFace, FontLayout, Fonts, Scale, Selection},
};

/// A line in visual order, measured from its left edge.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedLine {
    pub glyphs: Vec<ShapedGlyph>,
    pub measurement: TextMeasurement,
}

/// A glyph with its original UTF-8 byte index and position relative to the line's top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedGlyph {
    pub glyph_id: u32,
    pub cluster: usize,
    pub position: [f32; 2],
    pub advance: f32,
    pub(super) selection: Selection,
    pub(super) pen_x: f32,
    pub(super) scale: Scale,
    pub(super) bold_width: u32,
}

struct Candidate<'a> {
    selection: Selection,
    face: &'a FontFace,
    font: FontRef<'a>,
    charmap: Charmap<'a>,
}

struct Item {
    range: Range<usize>,
    script: Script,
    candidate: usize,
    continues_grapheme: bool,
}

pub(super) fn line(
    fonts: &Fonts,
    layout: &FontLayout<'_>,
    text: &str,
    raster: Option<&RasterSettings>,
) -> Result<ShapedLine, TextError> {
    let mut line = ShapedLine {
        glyphs: Vec::new(),
        measurement: TextMeasurement {
            line_height: layout.cell.height() as f32,
            ..TextMeasurement::default()
        },
    };
    if text.is_empty() {
        line.measurement.carets.push(CaretPosition {
            byte_offset: 0,
            x: 0.0,
        });
        return Ok(line);
    }

    let candidates = layout
        .chain
        .iter()
        .map(|&selection| {
            let face = fonts.face(selection.face).ok_or(TextError::InvalidSize)?;
            let font = face.open()?;
            let charmap = font.charmap();
            Ok(Candidate {
                selection,
                face,
                font,
                charmap,
            })
        })
        .collect::<Result<Vec<_>, TextError>>()?;
    let plain_features = [
        b"kern", b"liga", b"clig", b"dlig", b"hlig", b"calt", b"rand", b"trak", b"frac", b"numr", b"dnom",
        b"HARF", b"BUZZ",
    ]
    .map(|tag| Feature::new(Tag::new(tag), 0, ..));
    // Keep required composition, script shaping and mark positioning enabled.
    let features = match layout.role.shaping {
        Shaping::Full => &[][..],
        Shaping::Plain => &plain_features,
    };
    let bidi = ParagraphBidiInfo::new(text, None);
    let (levels, runs) = bidi.visual_runs(0..text.len());
    let mut buffer = UnicodeBuffer::new();
    let mut pen = 0.0;
    let v40_advances = raster.is_some_and(|raster| {
        raster.hinting == Hinting::TruetypeV40 && raster.advance != Some(Advance::Round)
    });
    for range in runs {
        let rtl = levels.get(range.start).is_some_and(unicode_bidi::Level::is_rtl);
        let Some(run) = text.get(range.clone()) else {
            continue;
        };
        let mut items = itemise(run, &candidates, rtl, features);
        if rtl {
            items.reverse();
        }
        for item in items {
            let Some(candidate) = candidates.get(item.candidate) else {
                continue;
            };
            let Some(part) = run.get(item.range.clone()) else {
                continue;
            };
            let start = range.start + item.range.start;
            for (offset, ch) in part.char_indices() {
                buffer.add(ch, (start + offset) as u32);
            }
            if let Some(pre) = run.get(..item.range.start) {
                buffer.set_pre_context(pre);
            }
            if let Some(post) = run.get(item.range.end..) {
                buffer.set_post_context(post);
            }
            set_segment_properties(&mut buffer, item.script, rtl);
            let mut flags = BufferFlags::REMOVE_DEFAULT_IGNORABLES;
            flags.set(BufferFlags::BEGINNING_OF_TEXT, start == 0);
            flags.set(BufferFlags::END_OF_TEXT, start + part.len() == text.len());
            flags.set(BufferFlags::DO_NOT_INSERT_DOTTED_CIRCLE, item.continues_grapheme);
            buffer.set_flags(flags);

            let shaper = candidate.face.shaper.shaper(&candidate.font).build();
            let shaped = shaper.shape(buffer, ShapeOptions::new().features(features));
            let scale = candidate.face.scale(layout.role.size_basis, layout.pixels);
            let x_scale = v40_advances.then(|| scale.v40_x_scale());
            let bold_width = if candidate.selection.embolden {
                candidate.face.bold_width(scale)
            } else {
                0
            };
            let metrics = candidate
                .font
                .glyph_metrics(Size::unscaled(), LocationRef::default());
            let left = pen;
            let mut clusters: Vec<Cluster> = Vec::new();
            let mut adjustment = 0.0;
            let mut cluster_units = 0.0;
            for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
                let shaped_advance = f64::from(pos.x_advance);
                let nominal = if pos.x_advance == 0 {
                    0.0 // The shaper may zero a mark's advance.
                } else {
                    metrics
                        .advance_width(GlyphId::new(info.glyph_id))
                        .map_or(shaped_advance, f64::from)
                };
                // Round widths independently, then distribute the rounded cumulative
                // positioning adjustment so a split kerning pair rounds only once.
                let previous_adjustment = scale.pixels(adjustment).round();
                adjustment += shaped_advance - nominal;
                let advance = if let Some(x_scale) = x_scale {
                    let a26 = ((nominal as i128) * x_scale + 0x8000) >> 16;
                    ((a26 + 32) >> 6) as f64
                } else {
                    scale.pixels(nominal).round()
                } + f64::from(bold_width);
                let positioning = scale.pixels(adjustment).round() - previous_adjustment;
                let cluster = info.cluster as usize;
                let end = pen + advance + positioning;
                let anchor = match clusters.last_mut().filter(|c| c.start == cluster) {
                    Some(last) => {
                        last.right = end;
                        last.left
                    }
                    None => {
                        cluster_units = 0.0;
                        clusters.push(Cluster {
                            start: cluster,
                            left: pen,
                            right: end,
                        });
                        pen
                    }
                };
                line.glyphs.push(ShapedGlyph {
                    glyph_id: info.glyph_id,
                    cluster,
                    position: [
                        (anchor + scale.pixels(cluster_units + f64::from(pos.x_offset))) as f32,
                        (layout.cell.ascent - scale.pixels(f64::from(pos.y_offset))) as f32,
                    ],
                    advance: advance as f32,
                    selection: candidate.selection,
                    pen_x: pen as f32,
                    scale,
                    bold_width,
                });
                cluster_units += shaped_advance;
                pen = end;
            }
            let edge = if rtl { pen } else { left };
            append_carets(
                &mut line.measurement.carets,
                clusters,
                text,
                start..start + part.len(),
                rtl,
                edge,
            );
            buffer = shaped.clear();
        }
    }
    line.measurement.width = pen as f32;
    let boundaries: Vec<_> = text.grapheme_indices(true).map(|(start, _)| start).collect();
    line.measurement.carets.retain(|caret| {
        caret.byte_offset == text.len() || boundaries.binary_search(&caret.byte_offset).is_ok()
    });
    line.measurement.carets.sort_by(|a, b| a.x.total_cmp(&b.x));
    line.measurement.carets.dedup();
    Ok(line)
}

fn set_segment_properties(buffer: &mut UnicodeBuffer, script: Script, rtl: bool) {
    buffer.set_direction(if rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    if let Some(script) =
        harfrust::Script::from_iso15924_tag(Tag::from_be_bytes(script.as_iso15924_tag().to_be_bytes()))
    {
        buffer.set_script(script);
    }
}

fn itemise(run: &str, candidates: &[Candidate<'_>], rtl: bool, features: &[Feature]) -> Vec<Item> {
    let graphemes: Vec<_> = run
        .grapheme_indices(true)
        .map(|(offset, text)| {
            let script = text
                .chars()
                .map(|ch| ch.script())
                .find(|&script| !matches!(script, Script::Common | Script::Inherited | Script::Unknown));
            (offset, text, script)
        })
        .collect();

    let mut upcoming = graphemes.iter().filter_map(|&(_, _, script)| script).peekable();
    let mut previous = None;
    let mut items: Vec<Item> = Vec::new();
    for &(offset, text, script) in &graphemes {
        let script = if let Some(script) = script {
            upcoming.next();
            previous = Some(script);
            script
        } else {
            let extensions = ScriptExtension::for_str(text);
            previous
                .into_iter()
                .chain(upcoming.peek().copied())
                .find(|&script| extensions.contains_script(script))
                .or_else(|| {
                    extensions
                        .iter()
                        .find(|&s| !matches!(s, Script::Common | Script::Inherited | Script::Unknown))
                })
                .unwrap_or(Script::Common)
        };
        if let Some(candidate) = fallback(text, candidates, script, rtl, features) {
            append_item(&mut items, offset..offset + text.len(), script, candidate, false);
        } else {
            // If no face covers the whole grapheme, draw each available character.
            let mut candidate = 0;
            for (start, ch) in text.char_indices() {
                if !coverage_ignorable(ch) {
                    candidate = candidates.iter().position(|face| face.covers(ch)).unwrap_or(0);
                }
                let end = offset + start + ch.len_utf8();
                append_item(&mut items, offset + start..end, script, candidate, start != 0);
            }
        }
    }
    items
}

fn append_item(
    items: &mut Vec<Item>,
    range: Range<usize>,
    script: Script,
    candidate: usize,
    continues_grapheme: bool,
) {
    if let Some(last) = items
        .last_mut()
        .filter(|item| item.script == script && item.candidate == candidate)
    {
        last.range.end = range.end;
    } else {
        items.push(Item {
            range,
            script,
            candidate,
            continues_grapheme,
        });
    }
}

impl Candidate<'_> {
    fn covers(&self, ch: char) -> bool {
        self.charmap.map(ch).is_some_and(|id| id.to_u32() != 0)
    }
}

fn fallback(
    grapheme: &str,
    candidates: &[Candidate<'_>],
    script: Script,
    rtl: bool,
    features: &[Feature],
) -> Option<usize> {
    // Keep bases and marks together whenever a face can shape both.
    candidates.iter().position(|candidate| {
        let mapped = grapheme
            .chars()
            .filter(|&ch| !coverage_ignorable(ch))
            .all(|ch| candidate.covers(ch));
        // HarfRust can compose a cluster into a mapped glyph even when some
        // constituents have no cmap entry (for example, a decomposed syllable).
        mapped || shapes_without_missing_glyph(candidate, grapheme, script, rtl, features)
    })
}

fn shapes_without_missing_glyph(
    candidate: &Candidate<'_>,
    grapheme: &str,
    script: Script,
    rtl: bool,
    features: &[Feature],
) -> bool {
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(grapheme);
    set_segment_properties(&mut buffer, script, rtl);
    buffer.set_flags(BufferFlags::REMOVE_DEFAULT_IGNORABLES | BufferFlags::DO_NOT_INSERT_DOTTED_CIRCLE);
    let shaped = candidate
        .face
        .shaper
        .shaper(&candidate.font)
        .build()
        .shape(buffer, ShapeOptions::new().features(features));
    !shaped.glyph_infos().is_empty() && shaped.glyph_infos().iter().all(|info| info.glyph_id != 0)
}

fn coverage_ignorable(ch: char) -> bool {
    ch.is_control()
        || matches!(ch,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

struct Cluster {
    start: usize,
    left: f64,
    right: f64,
}

fn append_carets(
    carets: &mut Vec<CaretPosition>,
    mut clusters: Vec<Cluster>,
    text: &str,
    range: Range<usize>,
    rtl: bool,
    edge: f64,
) {
    if rtl {
        clusters.reverse();
    }
    if clusters.first().is_none_or(|cluster| cluster.start > range.start) {
        clusters.insert(
            0,
            Cluster {
                start: range.start,
                left: edge,
                right: edge,
            },
        );
    }
    for (index, cluster) in clusters.iter().enumerate() {
        let end = clusters.get(index + 1).map_or(range.end, |next| next.start);
        let Some(span) = text.get(cluster.start..end) else {
            continue;
        };
        let (x0, x1) = if rtl {
            (cluster.right, cluster.left)
        } else {
            (cluster.left, cluster.right)
        };
        // An OpenType ligature can cover multiple graphemes. Give each grapheme
        // a stop within the cluster while keeping combining sequences indivisible.
        let offsets: Vec<_> = span.grapheme_indices(true).map(|(i, _)| i).collect();
        for (index, offset) in offsets.iter().enumerate() {
            let x = x0 + (x1 - x0) * (index as f64 / offsets.len() as f64);
            carets.push(CaretPosition {
                byte_offset: cluster.start + offset,
                x: x as f32,
            });
        }
        carets.push(CaretPosition {
            byte_offset: end,
            x: x1 as f32,
        });
    }
}
