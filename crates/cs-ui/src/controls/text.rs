//! Text layout, clipping and pointer events (UIS-033, UIS-062 to UIS-064).

use std::{cell::RefCell, ops::Range};

use cs_formats::layout::{Font, HorizontalAlign, Rect, Text, VerticalAlign};

use crate::{
    NodeId, UiEvent,
    input::UiInput,
    text::{
        MAX_TEXT_BYTES, TextDraw, TextError, TextFrame, TextMetrics, WrapMode,
        markup::{self, Span, Style},
    },
    tree::UiNode,
};

use super::{clip_quad, paint::edit_tail};

#[derive(Debug, Default)]
pub struct TextControl {
    /// Parse authored or otherwise trusted text as UIS-063 markup.
    pub markup: bool,
    pub first_line: usize,
    /// Drop one leading space on each line of quest text.
    pub trim_line_start: bool,
    /// Advance multi-line text by the measured cell height + line spacing instead of the renderer's line feed, for
    /// bodies whose visible rows the client counts itself (STR-025; HLP-032, HLP-051, NQP-023).
    pub cell_pitch: bool,
    /// Preformatted spans, for example from STR-012 formatting with player text kept literal.
    pub spans: Option<Vec<Span>>,
    /// Pixels at UI scale 1 a line's width may not come within of the control's: a line breaks where its width plus
    /// this would exceed the control's (NQP-023). 0 breaks at the control's width.
    pub wrap_margin: u16,
    /// Pre-wrapped lines with their own ARGB colours, bottom-aligned unless `rows_from_top`.
    pub rows: Option<Vec<(String, u32)>>,
    /// Draw `rows` from the control's top row down instead of up from its bottom row.
    pub rows_from_top: bool,
    /// A runtime style can replace layout and font-role effects with these pixel offsets.
    pub effect_offsets: Option<&'static [[f32; 2]]>,
    first_wrap: RefCell<Option<FirstWrap>>,
}

#[derive(Debug)]
struct FirstWrap {
    font: Font,
    text: String,
    width: f32,
    scale: f32,
    authored: bool,
}

impl TextControl {
    fn authored_wrap(&self, font: &Font, text: &str, width: f32, scale: f32) -> bool {
        let mut first = self.first_wrap.borrow_mut();
        let authored = first.as_ref().is_none_or(|first| first.font != *font);
        if let Some(first) = first.as_ref()
            && first.font == *font
            && first.text == text
            && first.width == width
            && first.scale == scale
        {
            return first.authored;
        }
        *first = Some(FirstWrap {
            font: font.clone(),
            text: text.to_owned(),
            width,
            scale,
            authored,
        });
        authored
    }
}

/// Returns byte ranges for literal text wrapped with the active UIS-033 policy.
pub fn plain_line_ranges(
    metrics: &mut impl TextMetrics,
    font: &Font,
    scale: f32,
    value: &str,
    width: f32,
) -> Vec<Range<usize>> {
    if value.is_empty() {
        return Vec::new();
    }
    let value = value.strip_suffix('\n').unwrap_or(value);
    StyledText::new(value, None, font, u32::MAX, scale)
        .lines(metrics, width, false)
        .into_iter()
        .map(|line| line.bytes)
        .collect()
}

/// Returns the number of wrapped lines and the number that fit in the text rectangle.
pub fn scroll_extent(
    metrics: &mut impl TextMetrics,
    spec: &Text,
    state: &TextControl,
    value: &str,
    [left, top, right, bottom]: Rect,
    scale: crate::placement::UiScale,
) -> (usize, usize) {
    let factor = scale.factor() as f32;
    let width = right.saturating_sub(left) as f32;
    let (_, lines, font) = control_lines(metrics, spec, state, value, width, factor);
    let count = lines.len();
    let pitch =
        (metrics.measure(&font, factor, " ").line_height + scale.pixels(spec.line_spacing) as f32).max(1.0);
    (
        count,
        (bottom.saturating_sub(top) as f32 / pitch).floor() as usize,
    )
}

/// Reports a text's clicks to its parent (UIS-033) without acting on the mouse (UIS-021): the controls behind
/// it are still asked. A label stored after its button (51f §1.3: asked first) must not take the button's
/// press, as legacy message boxes with sibling `O K` labels show.
pub(super) fn mouse(node: &UiNode, id: NodeId, input: &UiInput, events: &mut Vec<UiEvent>) -> bool {
    if !input.cursor.is_some_and(|point| node.hit_test(point)) {
        return false;
    }
    if input.left.press {
        events.push(UiEvent::Click { node: id });
    }
    if input.left.double {
        events.push(UiEvent::DoubleClick { node: id });
    }
    if input.right.press {
        events.push(UiEvent::RightClick { node: id });
    }
    false
}

pub(super) fn bounded(text: &str) -> &str {
    text.get(..text.floor_char_boundary(text.len().min(MAX_TEXT_BYTES)))
        .unwrap_or_default()
}

#[derive(Debug)]
struct Run {
    bytes: Range<usize>,
    font: Font,
    colour: u32,
}

#[derive(Debug)]
pub(super) struct Line {
    bytes: Range<usize>,
    width: f32,
    cut: bool,
}

pub(super) struct StyledText {
    plain: String,
    trim_line_start: bool,
    runs: Vec<Run>,
    scale: f32,
    effect_offsets: Option<&'static [[f32; 2]]>,
}

impl StyledText {
    pub fn new(text: &str, state: Option<&TextControl>, font: &Font, colour: u32, scale: f32) -> Self {
        Self::with_markup(text, state, font, colour, scale, markup::UnknownTags::Text)
    }

    fn with_markup(
        text: &str,
        state: Option<&TextControl>,
        font: &Font,
        colour: u32,
        scale: f32,
        unknown_tags: markup::UnknownTags,
    ) -> Self {
        let text = bounded(text);
        let mut styled = if let Some(spans) = state.and_then(|state| state.spans.as_deref()) {
            Self::from_spans(spans, font, colour, scale)
        } else if state.is_some_and(|state| state.markup) {
            Self::from_spans(
                &markup::parse_with_policy(text, unknown_tags),
                font,
                colour,
                scale,
            )
        } else {
            Self::from_spans(
                &[Span {
                    text: text.to_owned(),
                    style: Style::default(),
                }],
                font,
                colour,
                scale,
            )
        };
        styled.trim_line_start = state.is_some_and(|state| state.trim_line_start);
        styled.effect_offsets = state.and_then(|state| state.effect_offsets);
        styled
    }

    /// UIS-035 (IWN-083A, Q-2597): runs of text drawn one after another as one line, each in its own packed ARGB
    /// colour, without markup.
    pub(super) fn coloured<'a>(
        parts: impl IntoIterator<Item = (&'a str, u32)>,
        font: &Font,
        scale: f32,
    ) -> Self {
        let mut plain = String::new();
        let mut runs: Vec<Run> = Vec::new();
        for (whole, colour) in parts {
            let remaining = MAX_TEXT_BYTES - plain.len();
            let end = whole.floor_char_boundary(remaining.min(whole.len()));
            let Some(text) = whole.get(..end) else { break };
            if !text.is_empty() {
                let start = plain.len();
                plain.push_str(text);
                if let Some(last) = runs.last_mut()
                    && last.colour == colour
                {
                    last.bytes.end = plain.len();
                } else {
                    runs.push(Run {
                        bytes: start..plain.len(),
                        font: font.clone(),
                        colour,
                    });
                }
            }
            if end < whole.len() {
                break;
            }
        }
        Self {
            plain,
            trim_line_start: false,
            runs,
            scale,
            effect_offsets: None,
        }
    }

    fn from_spans(spans: &[Span], font: &Font, colour: u32, scale: f32) -> Self {
        let mut plain = String::new();
        let mut runs: Vec<Run> = Vec::new();
        for span in spans {
            let remaining = MAX_TEXT_BYTES - plain.len();
            let end = span.text.floor_char_boundary(remaining.min(span.text.len()));
            let Some(text) = span.text.get(..end) else { break };
            if !text.is_empty() {
                let start = plain.len();
                plain.push_str(text);
                let mut font = font.clone();
                font.bold |= span.style.bold;
                let colour = match span.style.colour {
                    Some([r, g, b]) => u32::from_be_bytes([colour.to_be_bytes()[0], r, g, b]),
                    None => colour,
                };
                if let Some(last) = runs.last_mut()
                    && last.font == font
                    && last.colour == colour
                {
                    last.bytes.end = plain.len();
                } else {
                    runs.push(Run {
                        bytes: start..plain.len(),
                        font,
                        colour,
                    });
                }
            }
            if end < span.text.len() {
                break;
            }
        }
        Self {
            plain,
            trim_line_start: false,
            runs,
            scale,
            effect_offsets: None,
        }
    }

    fn slices(&self, bytes: Range<usize>) -> impl Iterator<Item = (&Run, &str)> {
        self.runs.iter().filter_map(move |run| {
            let start = bytes.start.max(run.bytes.start);
            let end = bytes.end.min(run.bytes.end);
            (start < end)
                .then(|| self.plain.get(start..end).map(|text| (run, text)))
                .flatten()
        })
    }

    fn width(&self, metrics: &mut impl TextMetrics, bytes: Range<usize>) -> f32 {
        self.slices(bytes)
            .map(|(run, text)| metrics.measure(&run.font, self.scale, text).width)
            .sum()
    }

    pub fn lines(&self, metrics: &mut impl TextMetrics, max_width: f32, single_line: bool) -> Vec<Line> {
        let carry = !single_line && metrics.wrap_mode() == WrapMode::Carry;
        let mut lines = Vec::new();
        let mut offset = 0;
        for paragraph in self.plain.split('\n') {
            let text = paragraph.strip_suffix('\r').unwrap_or(paragraph);
            let end = offset + text.len();
            if carry {
                self.carry_lines(metrics, max_width, offset..end, &mut lines);
                offset += paragraph.len() + 1;
                continue;
            }
            let mut start = self.line_start(offset..end);
            let boundaries: Vec<_> = text
                .char_indices()
                .skip(1)
                .map(|(i, _)| offset + i)
                .chain([end])
                .collect();
            loop {
                let width = self.width(metrics, start..end);
                if width <= max_width || start == end {
                    lines.push(Line {
                        bytes: start..end,
                        width,
                        cut: false,
                    });
                    break;
                }

                let (_, candidates) = boundaries.split_at(boundaries.partition_point(|&i| i <= start));
                let fitting =
                    candidates.partition_point(|&index| self.width(metrics, start..index) <= max_width);
                let cut = fitting
                    .checked_sub(1)
                    .and_then(|i| candidates.get(i))
                    .copied()
                    .unwrap_or(start);
                if single_line {
                    lines.push(Line {
                        bytes: start..cut,
                        width: self.width(metrics, start..cut),
                        cut: true,
                    });
                    break;
                }
                // Even a glyph wider than the whole line gets a line of its own and is clipped.
                let hard_end = if cut == start {
                    candidates.first().copied().unwrap_or(end)
                } else {
                    cut
                };
                let Some(remaining) = self.plain.get(start..end) else {
                    break;
                };
                let Some(prefix) = self.plain.get(start..hard_end) else {
                    break;
                };
                let wrap = remaining
                    .get(prefix.len()..)
                    .is_some_and(|rest| rest.starts_with(' '))
                    .then_some(prefix.len())
                    .or_else(|| prefix.rfind(' '))
                    .filter(|&space| {
                        space > 0
                            && !prefix
                                .get(..space)
                                .unwrap_or_default()
                                .trim_matches(' ')
                                .is_empty()
                    });
                let (line_end, next) = if let Some(space) = wrap {
                    let word = remaining.get(..space).unwrap_or_default().trim_end_matches(' ');
                    let tail = remaining.get(space..).unwrap_or_default();
                    (start + word.len(), end - tail.trim_start_matches(' ').len())
                } else {
                    (hard_end, hard_end)
                };
                lines.push(Line {
                    bytes: start..line_end,
                    width: self.width(metrics, start..line_end),
                    cut: false,
                });
                start = self.line_start(next..end);
                if start == end {
                    break;
                }
            }
            if single_line {
                break;
            }
            offset += paragraph.len() + 1;
        }
        lines
    }

    fn line_start(&self, bytes: Range<usize>) -> usize {
        bytes.start
            + usize::from(
                self.trim_line_start && self.plain.get(bytes).is_some_and(|text| text.starts_with(' ')),
            )
    }

    fn carry_lines(
        &self,
        metrics: &mut impl TextMetrics,
        max_width: f32,
        bytes: Range<usize>,
        lines: &mut Vec<Line>,
    ) {
        let chars: Vec<_> = self
            .slices(bytes.clone())
            .flat_map(|(run, text)| {
                let start = bytes.start.max(run.bytes.start);
                text.char_indices()
                    .map(move |(at, ch)| (start + at, ch, &run.font))
            })
            .map(|(at, ch, font)| {
                let width = metrics
                    .measure(font, self.scale, ch.encode_utf8(&mut [0; 4]))
                    .width;
                (at, ch, width)
            })
            .collect();
        let offset = |index| chars.get(index).map_or(bytes.end, |&(at, _, _)| at);
        let first_line = lines.len();
        let mut start = 0;
        let mut index = usize::from(self.line_start(bytes.clone()) > bytes.start);
        if index != 0 {
            start = index;
        }
        let mut x = 0.0;
        let mut space = None;
        while let Some(&(at, ch, advance)) = chars.get(index) {
            let leading_space = ch == ' ' && at == 0;
            if ch == ' ' && !leading_space {
                space = Some(index);
            }
            let tail = self.plain.get(at + ch.len_utf8()..).unwrap_or_default();
            if x + advance > max_width && !tail.is_empty() && !leading_space {
                let (end, resume) = if ch == ' ' {
                    let end = if tail.chars().nth(1).is_none() {
                        index
                    } else {
                        index + 1
                    };
                    (end, index + 1)
                } else if let Some(space) = space {
                    // The first character of the new line counts at the overflowing character's width.
                    (space + 1, space + 2)
                } else {
                    (index, index + 1)
                };
                let range = offset(start)..offset(end);
                lines.push(Line {
                    width: self.width(metrics, range.clone()),
                    bytes: range,
                    cut: false,
                });
                start = end;
                x = advance;
                index = resume;
                if self.trim_line_start && chars.get(start).is_some_and(|&(_, ch, _)| ch == ' ') {
                    start += 1;
                    index = start;
                    x = 0.0;
                }
                space = None;
            } else {
                x += advance;
                index += 1;
            }
        }
        if start < chars.len() || chars.is_empty() || self.trim_line_start && lines.len() == first_line {
            let range = offset(start)..bytes.end;
            lines.push(Line {
                width: self.width(metrics, range.clone()),
                bytes: range,
                cut: false,
            });
        }
    }

    pub fn draw(
        &self,
        frame: &mut TextFrame<'_>,
        line: &Line,
        [left, y]: [f32; 2],
        shadow: bool,
        clip: [f32; 4],
    ) -> Result<(), TextError> {
        let first = frame.draw_list().quads.len();
        let mut x = left;
        let mut cell: f32 = 0.0;
        let mut ranges = Vec::new();
        let result = (|| {
            for (run, text) in self.slices(line.bytes.clone()) {
                let options = TextDraw {
                    origin: [x, y],
                    colour: run.colour,
                    drop_shadow: shadow,
                    effect_offsets: self.effect_offsets,
                    ..TextDraw::default()
                };
                let start = frame.draw_list().quads.len();
                let [shadows, outlines] = frame.draw_control(&run.font, self.scale, text, options)?;
                let end = frame.draw_list().quads.len();
                ranges.push([
                    start..start + shadows,
                    start + shadows..start + shadows + outlines,
                    start + shadows + outlines..end,
                ]);
                let metrics = frame.measure(&run.font, self.scale, text);
                x += metrics.width;
                cell = cell.max(metrics.line_height);
            }
            Ok(())
        })();
        // Keep every span's shadow and outline underneath the whole line.
        if ranges.len() > 1 {
            let quads = &mut frame.draw_list().quads;
            let spans = quads.split_off(first);
            for layer in 0..3 {
                for span in &ranges {
                    if let Some(range) = span.get(layer)
                        && let Some(layer) = spans.get(range.start - first..range.end - first)
                    {
                        quads.extend_from_slice(layer);
                    }
                }
            }
        }
        edit_tail(frame, first, |quad| clip_quad(quad, clip));
        if frame.draw_list().quads.len() > first
            && let Some(lines) = &mut frame.text_lines
        {
            lines.push(super::DrawnTextLine {
                bounds: [left, y, x, y + cell],
                control: clip,
            });
        }
        result
    }
}

impl Line {
    pub fn width(&self) -> f32 {
        self.width
    }
}

fn control_lines(
    metrics: &mut impl TextMetrics,
    spec: &Text,
    state: &TextControl,
    value: &str,
    width: f32,
    scale: f32,
) -> (StyledText, Vec<Line>, Font) {
    let width = (width - f32::from(state.wrap_margin) * scale).max(0.0);
    let mut font = spec.font.clone();
    let mut styled = StyledText::with_markup(
        value,
        Some(state),
        &font,
        spec.colour,
        scale,
        metrics.unknown_tags(),
    );
    let regular = !spec.single_line && spec.shadow && metrics.shadow_multiline_regular();
    let authored = regular && state.authored_wrap(&font, &styled.plain, width, scale);
    let first_lines = authored.then(|| styled.lines(metrics, width, false));
    if regular {
        font.bold = false;
        font.italic = false;
        for run in &mut styled.runs {
            run.font.bold = false;
            run.font.italic = false;
        }
    }
    let lines = first_lines.unwrap_or_else(|| styled.lines(metrics, width, spec.single_line));
    (styled, lines, font)
}

pub(super) fn draw(
    frame: &mut TextFrame<'_>,
    spec: &Text,
    state: &TextControl,
    value: &str,
    rect: Rect,
    scale: crate::placement::UiScale,
) -> Result<(), TextError> {
    let clip @ [l, t, r, b] = rect.map(|axis| axis as f32);
    let scale_factor = scale.factor() as f32;
    if let Some(rows) = &state.rows {
        let [cell, _] = frame.line_heights(&spec.font, scale_factor);
        if cell > 0.0 {
            let top = if state.rows_from_top {
                t
            } else {
                b - cell * rows.len() as f32
            };
            for (index, (text, colour)) in rows.iter().enumerate() {
                let y = top + index as f32 * cell;
                let styled = StyledText::new(text, None, &spec.font, *colour, scale_factor);
                let line = Line {
                    bytes: 0..bounded(text).len(),
                    width: 0.0,
                    cut: false,
                };
                styled.draw(frame, &line, [l, y], spec.shadow, clip)?;
            }
        }
        return Ok(());
    }
    let (styled, lines, font) = control_lines(frame, spec, state, value, r - l, scale_factor);
    let [cell, line_feed] = frame.line_heights(&font, scale_factor);
    if spec.single_line {
        if let Some(line) = lines.first() {
            let x = if line.cut {
                l
            } else {
                match spec.align {
                    HorizontalAlign::Left => l,
                    HorizontalAlign::Centre => l + ((r - l - line.width) / 2.0).floor(),
                    HorizontalAlign::Right => r - line.width,
                }
            };
            let y = match spec.valign {
                VerticalAlign::Top => t,
                VerticalAlign::Middle => t + ((b - t - cell) / 2.0).floor(),
                VerticalAlign::Bottom => b - cell,
            };
            styled.draw(frame, line, [x, y], spec.shadow, clip)?;
        }
    } else if cell > 0.0 {
        let spacing = scale.pixels(spec.line_spacing) as f32;
        let count = ((b - t) / (cell + spacing).max(1.0)).floor() as usize;
        let feed = if state.cell_pitch { cell } else { line_feed };
        let advance = (feed + spacing).max(1.0);
        for (index, line) in lines.iter().skip(state.first_line).take(count).enumerate() {
            styled.draw(frame, line, [l, t + index as f32 * advance], spec.shadow, clip)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::TextMeasurement;

    struct Metrics(WrapMode);

    impl TextMetrics for Metrics {
        fn measure(&mut self, _: &Font, _: f32, text: &str) -> TextMeasurement {
            let width = match text {
                "AA" => 10.0, // Simulate a pair whose shaped width differs from the sum.
                _ => text
                    .chars()
                    .map(|ch| match ch {
                        'A' | 'D' => 7.0,
                        'B' => 8.0,
                        'a' => 3.0,
                        'c' => 2.0,
                        'É' | '🙂' => 6.0,
                        _ => 1.0,
                    })
                    .sum(),
            };
            TextMeasurement {
                width,
                ..Default::default()
            }
        }

        fn wrap_mode(&self) -> WrapMode {
            self.0
        }
    }

    fn lines(text: &str, width: f32, mode: WrapMode, single_line: bool) -> Vec<(String, f32)> {
        let font = Font {
            role: "ui".into(),
            size: 9.0,
            bold: false,
            italic: false,
        };
        let styled = StyledText::new(text, None, &font, 0xffff_ffff, 1.0);
        styled
            .lines(&mut Metrics(mode), width, single_line)
            .into_iter()
            .map(|line| (styled.plain[line.bytes].to_owned(), line.width))
            .collect()
    }

    #[test] // T-UIS-02 (UIS-033)
    fn carry_breaks_after_the_earlier_space_and_counts_one_utf8_character_at_the_carried_width() {
        for ch in ['É', '🙂'] {
            let text = format!("a {ch}iDaa");
            assert_eq!(
                lines(&text, 10.0, WrapMode::Carry, false),
                [("a ".into(), 4.0), (format!("{ch}iD"), 14.0), ("aa".into(), 6.0)]
            );
        }
    }

    #[test] // T-UIS-02 (UIS-033)
    fn carry_counts_each_advance_and_breaks_before_a_character_without_a_space() {
        assert_eq!(
            lines("AAa", 10.0, WrapMode::Plain, false),
            [("AA".into(), 10.0), ("a".into(), 3.0)]
        );
        assert_eq!(
            lines("AAa", 10.0, WrapMode::Carry, false),
            [("A".into(), 7.0), ("Aa".into(), 10.0)]
        );
        assert_eq!(lines("AAa", 10.0, WrapMode::Carry, true), [("AA".into(), 10.0)]);
    }

    #[test] // T-UIS-02 (UIS-033)
    fn carry_breaks_after_the_overflowing_space_and_counts_the_next_character_normally() {
        assert_eq!(
            lines("a aaa Baaac", 13.0, WrapMode::Carry, false),
            [("a aaa ".into(), 14.0), ("Ba".into(), 11.0), ("aac".into(), 8.0)]
        );
    }

    #[test] // T-UIS-02 (UIS-033)
    fn carry_keeps_an_overflowing_last_character_and_breaks_before_a_second_last_space() {
        assert_eq!(
            lines("aaa É", 9.0, WrapMode::Carry, false),
            [("aaa".into(), 9.0), (" É".into(), 7.0)]
        );
        assert_eq!(
            lines("aaa ", 9.0, WrapMode::Carry, false),
            [("aaa ".into(), 10.0)]
        );
        assert_eq!(lines("aB", 9.0, WrapMode::Carry, false), [("aB".into(), 11.0)]);
    }

    #[test] // T-UIS-02 (UIS-033)
    fn carry_ignores_the_leading_space_as_a_break_point_and_resets_at_line_feeds() {
        assert_eq!(
            lines(" aAaa", 7.0, WrapMode::Carry, false),
            [(" a".into(), 4.0), ("A".into(), 7.0), ("aa".into(), 6.0)]
        );
        assert_eq!(
            lines("a a\nAA\n\nb", 10.0, WrapMode::Carry, false),
            [
                ("a a".into(), 7.0),
                ("A".into(), 7.0),
                ("A".into(), 7.0),
                ("".into(), 0.0),
                ("b".into(), 1.0)
            ]
        );
    }
}
