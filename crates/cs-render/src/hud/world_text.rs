//! Projected, depth-independent text before the screen windows (HUD-014).

use cs_formats::layout::Font;
use cs_platform::window::PixelSize;
use cs_profile::engine::hud::{TextEffect, TextStyle};
use cs_ui::text::{MAX_TEXT_BYTES, TextDraw, TextError, TextFrame, TextMetrics};

use crate::shading::{Camera, Mat4, Vec3};

#[derive(Debug, Clone)]
pub struct Line {
    pub text: String,
    pub style: TextStyle,
    pub colour: u32,
    /// Character wrap width at UI scale 1.
    pub wrap: Option<f32>,
}

#[derive(Debug)]
pub struct Label {
    pub entity: u32,
    pub position: Vec3,
    pub anchor: Vec3,
    /// The lines in bottom-to-top order.
    pub lines: Vec<Line>,
    /// Vertical gap at UI scale 1.
    pub gap: f32,
    pub name_symbols: Vec<NameSymbol>,
    pub name_decoration: Option<(usize, NameDecoration)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameDecoration {
    Box,
    Underline,
}

#[derive(Debug)]
pub struct NameSymbol {
    pub line: usize,
    pub asset: String,
    pub offset: f32,
    /// Size at UI scale 1. None uses the height of the name line.
    pub size: Option<[f32; 2]>,
}

#[derive(Debug, Clone, Copy)]
pub struct View {
    eye: Vec3,
    clip_from_world: Mat4,
    size: PixelSize,
}

impl View {
    pub fn new(camera: Camera, size: PixelSize) -> Self {
        Self {
            eye: camera.eye,
            clip_from_world: camera.projection * camera.view,
            size,
        }
    }

    pub fn eye(self) -> Vec3 {
        self.eye
    }

    /// HUD-014 clips on depth. Labels at the side can extend onto the viewport.
    pub fn project(self, point: Vec3) -> Option<[f32; 2]> {
        let clip = self.clip_from_world * point.extend(1.0);
        if !clip.is_finite() || clip.w <= 0.0 || clip.z < 0.0 || clip.z > clip.w {
            return None;
        }
        let x = (clip.x / clip.w + 1.0) * self.size.width as f32 * 0.5;
        let y = (1.0 - clip.y / clip.w) * self.size.height as f32 * 0.5;
        (x.abs() < i32::MAX as f32 && y.abs() < i32::MAX as f32).then_some([x.floor(), y.floor()])
    }

    pub fn contains(self, point: Vec3) -> bool {
        self.project(point).is_some_and(|[x, y]| {
            x >= 0.0 && y >= 0.0 && x < self.size.width as f32 && y < self.size.height as f32
        })
    }

    /// Tests a world-space sphere against the camera's clip planes.
    pub fn sphere_visible(self, centre: Vec3, radius: f32) -> bool {
        crate::shading::sphere_visible(self.clip_from_world, centre, radius)
    }
}

/// Places the world glyph quads ahead of the screen UI. Atlas uploads retain their
/// build order so both passes use the same glyph cache.
pub fn draw(frame: &mut TextFrame<'_>, view: View, labels: &[Label], scale: f32) -> Result<(), TextError> {
    let screen_quads = frame.draw_list().quads.len();
    let result = append_labels(frame, view, labels, scale);
    frame.draw_list().quads.rotate_left(screen_quads);
    result
}

pub fn append_labels(
    frame: &mut TextFrame<'_>,
    view: View,
    labels: &[Label],
    scale: f32,
) -> Result<(), TextError> {
    let mut projected: Vec<_> = labels
        .iter()
        .filter_map(|label| {
            let pixel = view.project(label.anchor)?;
            let distance = label.position.distance(view.eye());
            Some((distance, pixel, label))
        })
        .collect();
    projected.sort_by(|(distance_a, _, a), (distance_b, _, b)| {
        distance_b
            .total_cmp(distance_a)
            .then_with(|| a.entity.cmp(&b.entity))
    });
    for (_, pixel, label) in projected {
        for placed in place_label(frame, pixel, label, scale) {
            let PlacedRow {
                line: line_index,
                row: index,
                text,
                font,
                mut origin,
                width,
                height,
            } = placed;
            let Some(line) = label.lines.get(line_index) else {
                continue;
            };
            if index == 0 {
                use cs_ui::draw::{UiFilter, UiQuad, UiTexture};
                let symbols = label
                    .name_symbols
                    .iter()
                    .filter(|symbol| symbol.line == line_index);
                origin[0] += 8.0 * scale * symbols.clone().count() as f32;
                for symbol in symbols {
                    let [width, icon_height] = symbol
                        .size
                        .map_or([height; 2], |size| size.map(|value| value * scale));
                    let right = origin[0] - symbol.offset * scale;
                    let top = origin[1] + (height - icon_height) * 0.5;
                    frame.draw_list().quads.push(UiQuad {
                        texture: UiTexture::MappedAsset {
                            id: symbol.asset.clone(),
                            angle: 0.0,
                        },
                        rect: [right - width, top, right, top + icon_height],
                        uv: [0.0, 0.0, 1.0, 1.0],
                        colour: 0xffffffff,
                        filter: UiFilter::Point,
                    });
                }
                if let Some((line, decoration)) = label.name_decoration
                    && line == line_index
                {
                    let [x, y] = origin;
                    let edge = 2.0 * scale;
                    let thickness = scale;
                    let [l, t, r, b] = [x - edge, y - edge, x + width + edge, y + height + edge];
                    let underline = [[x, y + height, x + width, y + height + thickness]];
                    let border = [
                        [l, t, r, t + thickness],
                        [l, b - thickness, r, b],
                        [l, t + thickness, l + thickness, b - thickness],
                        [r - thickness, t + thickness, r, b - thickness],
                    ];
                    let rects: &[[f32; 4]] = match decoration {
                        NameDecoration::Box => &border,
                        NameDecoration::Underline => &underline,
                    };
                    frame.draw_list().quads.extend(rects.iter().map(|&rect| UiQuad {
                        texture: UiTexture::Solid,
                        rect,
                        uv: [0.0, 0.0, 1.0, 1.0],
                        colour: 0xff00ff00,
                        filter: UiFilter::Point,
                    }));
                }
            }
            let options = TextDraw {
                origin,
                colour: line.colour,
                ..TextDraw::default()
            };
            frame.draw_with_copies(
                &font,
                scale,
                text,
                options,
                text_effect_offsets(line.style.effect),
            )?;
        }
    }
    Ok(())
}

/// One row of a label's line, placed on screen (HUD-071).
#[derive(Debug, Clone, PartialEq)]
struct PlacedRow<'a> {
    line: usize,
    row: usize,
    text: &'a str,
    font: Font,
    origin: [f32; 2],
    width: f32,
    height: f32,
}

/// HUD-071: places a label's drawn lines bottom to top above the anchor's screen point `[x, y]`. A cursor starts at
/// y; for each line with text it moves up by the line's height (all its wrapped rows) + the gap, and the line's
/// top is there. Each row's left edge is x − ⌊the row's width ÷ 2⌋.
fn place_label<'a>(
    metrics: &mut impl TextMetrics,
    [x, mut cursor]: [f32; 2],
    label: &'a Label,
    scale: f32,
) -> Vec<PlacedRow<'a>> {
    let mut placed = Vec::new();
    for (line_index, line) in label.lines.iter().enumerate() {
        if line.text.is_empty() {
            continue;
        }
        let font = Font {
            role: line.style.role.clone(),
            size: line.style.size,
            bold: line.style.bold,
            italic: false,
        };
        let end = line.text.floor_char_boundary(MAX_TEXT_BYTES.min(line.text.len()));
        let text = line.text.get(..end).unwrap_or_default();
        let rows = rows(metrics, &font, text, line.wrap.map(|width| width * scale), scale);
        let height = metrics.measure(&font, scale, "").line_height;
        cursor -= height * rows.len() as f32 + label.gap * scale;
        for (index, text) in rows.into_iter().enumerate() {
            let width = metrics.measure(&font, scale, text).width;
            placed.push(PlacedRow {
                line: line_index,
                row: index,
                text,
                font: font.clone(),
                origin: [x - (width * 0.5).floor(), cursor + height * index as f32],
                width,
                height,
            });
        }
    }
    placed
}

fn rows<'a>(
    metrics: &mut impl TextMetrics,
    font: &Font,
    text: &'a str,
    limit: Option<f32>,
    scale: f32,
) -> Vec<&'a str> {
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let mut start = 0;
        if let Some(limit) = limit {
            for (offset, ch) in line.char_indices() {
                let end = offset + ch.len_utf8();
                if offset > start
                    && metrics
                        .measure(font, scale, line.get(start..end).unwrap_or_default())
                        .width
                        > limit
                {
                    rows.push(line.get(start..offset).unwrap_or_default());
                    start = offset;
                }
            }
        }
        rows.push(line.get(start..).unwrap_or_default());
    }
    rows
}

pub fn text_effect_offsets(effect: TextEffect) -> &'static [[f32; 2]] {
    effect.offsets()
}

#[cfg(test)]
mod tests {
    use cs_ui::text::TextMeasurement;

    use super::*;

    /// Every character is 7 px wide and a line is 12 px tall at scale 1, times the scale; size 20 fonts are 20 px.
    struct Fixed;

    impl TextMetrics for Fixed {
        fn measure(&mut self, font: &Font, scale: f32, text: &str) -> TextMeasurement {
            TextMeasurement {
                width: 7.0 * scale * text.chars().count() as f32,
                line_height: if font.size == 20.0 { 20.0 } else { 12.0 } * scale,
                carets: Vec::new(),
            }
        }
    }

    fn line(text: &str, size: f32, wrap: Option<f32>) -> Line {
        Line {
            text: text.into(),
            style: TextStyle {
                role: "name_plate".into(),
                size,
                bold: false,
                colour: 0xffffffff,
                effect: TextEffect::Shadow,
            },
            colour: 0xffffffff,
            wrap,
        }
    }

    // HUD-071: each line's left edge is the anchor's x − ⌊width ÷ 2⌋; bottom to top, the cursor moves up by the
    // line's height + `hud.plate.gap` and the line's top is drawn there. Empty lines take no space.
    #[test]
    fn hud_071_lines_stack_up_from_the_anchor_by_height_and_gap_centred_on_its_x() {
        let label = Label {
            entity: 1,
            position: Vec3::ZERO,
            anchor: Vec3::ZERO,
            lines: vec![
                line("Name", 12.0, None),
                line("", 12.0, None),
                line("Clan", 20.0, None),
                line("Long title", 12.0, Some(30.0)),
            ],
            gap: 5.0,
            name_symbols: Vec::new(),
            name_decoration: None,
        };
        let placed: Vec<_> = place_label(&mut Fixed, [100.0, 300.0], &label, 1.0)
            .into_iter()
            .map(|row| (row.line, row.row, row.text, row.origin))
            .collect();
        assert_eq!(
            placed,
            [
                // 28 px wide: left 100 − 14; up 12 + 5.
                (0, 0, "Name", [86.0, 283.0]),
                // The empty line is skipped; 20 px tall: up 20 + 5.
                (2, 0, "Clan", [86.0, 258.0]),
                // Wrapped at 30 px into "Long" (28 px), " tit" (28 px), "le" (14 px): up 3 × 12 + 5.
                (3, 0, "Long", [86.0, 217.0]),
                (3, 1, " tit", [86.0, 229.0]),
                (3, 2, "le", [93.0, 241.0]),
            ]
        );
        // An odd width rounds the half down; the gap scales with the UI.
        let odd = Label {
            lines: vec![line("abc", 12.0, None)],
            ..label
        };
        let placed = place_label(&mut Fixed, [100.0, 300.0], &odd, 2.0);
        assert_eq!(placed[0].origin, [100.0 - 21.0, 300.0 - 24.0 - 10.0]);
        assert_eq!(placed[0].width, 42.0);
        let single = place_label(&mut Fixed, [100.0, 300.0], &odd, 1.0);
        assert_eq!(single[0].origin, [100.0 - 10.0, 300.0 - 12.0 - 5.0]);
    }
}
