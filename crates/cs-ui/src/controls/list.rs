//! List rows, scrolling and selection (UIS-035).

use cs_formats::layout::{HorizontalAlign, Rect, TextValue};

use crate::{
    NodeId, UiEvent,
    input::{CursorPosition, UiInput},
    placement::contains_exclusive,
    text::{TextError, TextFrame},
};

use super::{outline, scrollbar::wheel_delta, text::StyledText};

pub const INHERIT_COLOUR: u32 = 0xefff_ffff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub text: String,
    pub colour: u32,
    pub tooltip: Option<TextValue>,
}

impl Row {
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            colour: INHERIT_COLOUR,
            tooltip: None,
        }
    }
}

/// UIS-035 (IWN-083A, Q-2597): a part of a row's line in its own packed ARGB colour; none is the row's colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSpan {
    pub text: String,
    pub colour: Option<u32>,
}

#[derive(Debug, Default)]
pub struct List {
    rows: Vec<Row>,
    icons: Vec<Option<String>>,
    notes: Vec<String>,
    /// Rows drawn as spans instead of their text; an empty entry draws the row as it is.
    spans: Vec<Vec<RowSpan>>,
    /// Where a row's line sits between the row's left and right; left by default.
    pub align: HorizontalAlign,
    pub spacing: i32,
    row_height: Option<f32>,
    pub selection_colour: Option<u32>,
    pub focus_outline: Option<u32>,
    /// Logical pixels between the list's rectangle and its focus outline; `None` keeps 2 physical pixels.
    pub focus_margin: Option<i32>,
    first_row: usize,
    selected: Option<usize>,
    remainder: f32,
}

impl List {
    pub fn set_row_height(&mut self, logical_pixels: f32) {
        self.row_height = Some(logical_pixels);
    }

    pub(super) fn row_height(&self, scale: f32) -> Option<i32> {
        self.row_height
            .map(|height| (height * scale).round().max(1.0) as i32)
    }

    pub fn set_rows(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        self.icons.clear();
        self.notes.clear();
        self.spans.clear();
        self.set_first_row(self.first_row);
        self.set_selected(self.selected);
    }

    /// Optional square images aligned with list rows.
    pub fn set_row_icons(&mut self, icons: Vec<Option<String>>) {
        self.icons = icons;
    }

    /// Optional second-column texts aligned with list rows, drawn from the middle of the row in its colour.
    pub fn set_row_notes(&mut self, notes: Vec<String>) {
        self.notes = notes;
    }

    #[must_use]
    pub fn row_notes(&self) -> &[String] {
        &self.notes
    }

    /// UIS-035 (IWN-083A, Q-2597): spans aligned with list rows, drawn one after another on the row's line, each in
    /// its colour (none: the row's), in place of the row's text; an empty entry draws the row's text. Set after
    /// [Self::set_rows], which clears them.
    pub fn set_row_spans(&mut self, spans: Vec<Vec<RowSpan>>) {
        self.spans = spans;
    }

    #[must_use]
    pub fn row_spans(&self) -> &[Vec<RowSpan>] {
        &self.spans
    }

    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    #[must_use]
    pub fn first_row(&self) -> usize {
        self.first_row
    }

    pub fn set_first_row(&mut self, row: usize) {
        self.first_row = row.min(self.rows.len());
    }

    #[must_use]
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn set_selected(&mut self, row: Option<usize>) -> bool {
        let selected = row.filter(|&i| i < self.rows.len());
        let changed = selected != self.selected;
        self.selected = selected;
        changed
    }

    pub(super) fn wheel(&mut self, notches: f32, id: NodeId, events: &mut Vec<UiEvent>) {
        let delta = wheel_delta(&mut self.remainder, notches);
        if delta == 0 || self.rows.is_empty() {
            return;
        }
        let row = self.selected.map_or_else(
            || if delta < 0 { self.rows.len() - 1 } else { 0 },
            |selected| {
                selected
                    .saturating_add_signed(delta as isize)
                    .min(self.rows.len() - 1)
            },
        );
        if self.set_selected(Some(row)) {
            events.push(UiEvent::SelectionChanged {
                node: id,
                selected: self.selected,
            });
        }
    }

    pub(super) fn row_at(&self, point: CursorPosition, geometry: Geometry) -> Option<usize> {
        self.visible_rows(geometry)
            .find_map(|(index, rect)| contains_exclusive(rect, point).then_some(index))
    }

    pub(super) fn mouse(
        &mut self,
        id: NodeId,
        geometry: Geometry,
        input: &UiInput,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(row) = input.cursor.and_then(|point| self.row_at(point, geometry)) else {
            return false;
        };
        if input.left.press && self.set_selected(Some(row)) {
            events.push(UiEvent::SelectionChanged {
                node: id,
                selected: self.selected,
            });
        }
        if input.left.double {
            events.push(UiEvent::RowDoubleClick { node: id, row });
        }
        input.left.press || input.left.double
    }

    pub(super) fn visible_rows(&self, geometry: Geometry) -> impl Iterator<Item = (usize, Rect)> + use<> {
        let [l, t, r, b] = geometry.rect;
        let first = if self.needs_scroll(geometry) {
            self.first_row
        } else {
            0
        };
        (first..self.rows.len()).map_while(move |index| {
            let y = i64::from(t) + (index - first) as i64 * i64::from(geometry.advance);
            let bottom = y + i64::from(geometry.cell);
            (geometry.cell > 0 && bottom < i64::from(b)).then_some((index, [l, y as i32, r, bottom as i32]))
        })
    }

    pub(super) fn needs_scroll(&self, geometry: Geometry) -> bool {
        let [_, t, _, b] = geometry.rect;
        let last = self.rows.len().saturating_sub(1) as i64 * i64::from(geometry.advance);
        !self.rows.is_empty()
            && geometry.cell > 0
            && i64::from(t) + last + i64::from(geometry.cell) >= i64::from(b)
    }

    pub(super) fn draw(
        &self,
        frame: &mut TextFrame<'_>,
        font: &cs_formats::layout::Font,
        row_colour: u32,
        scale: f32,
        geometry: Geometry,
    ) -> Result<(), TextError> {
        for (index, rect) in self.visible_rows(geometry) {
            let Some(row) = self.rows.get(index) else { continue };
            let row_rect @ [mut l, t, r, b] = rect.map(|value| value as f32);
            let icon_width = (b - t).min(r - l);
            if let Some(Some(id)) = self.icons.get(index)
                && icon_width > 0.0
            {
                use crate::draw::{UiFilter, UiQuad, UiTexture};
                frame.draw_list().quads.push(UiQuad {
                    texture: UiTexture::MappedAsset {
                        id: id.clone(),
                        angle: 0.0,
                    },
                    rect: [l, t, l + icon_width, b],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    colour: 0xffff_ffff,
                    filter: UiFilter::Point,
                });
                l += icon_width;
            }
            let clip = geometry.rect.map(|value| value as f32);
            let colour = if row.colour == INHERIT_COLOUR {
                row_colour
            } else {
                row.colour
            };
            let note = self.notes.get(index).filter(|note| !note.is_empty());
            let split = if note.is_some() {
                ((row_rect[0] + r) / 2.0).round().max(l)
            } else {
                r
            };
            let styled = match self.spans.get(index).filter(|spans| !spans.is_empty()) {
                Some(spans) => StyledText::coloured(
                    spans
                        .iter()
                        .map(|span| (span.text.as_str(), span.colour.unwrap_or(colour))),
                    font,
                    scale,
                ),
                None => StyledText::new(&row.text, None, font, colour, scale),
            };
            if let Some(line) = styled.lines(frame, split - l, true).first() {
                // The whole line, measured as the sum of its runs, takes the list's alignment.
                let room = (split - l - line.width()).max(0.0);
                let x = match self.align {
                    HorizontalAlign::Left => l,
                    HorizontalAlign::Centre => l + (room / 2.0).floor(),
                    HorizontalAlign::Right => l + room,
                };
                styled.draw(
                    frame,
                    line,
                    [x, t],
                    false,
                    [clip[0], clip[1], clip[2].min(split), clip[3]],
                )?;
            }
            if let Some(note) = note {
                let styled = StyledText::new(note, None, font, colour, scale);
                if let Some(line) = styled.lines(frame, r - split, true).first() {
                    styled.draw(
                        frame,
                        line,
                        [split, t],
                        false,
                        [clip[0].max(split), clip[1], clip[2], clip[3]],
                    )?;
                }
            }
            if Some(index) == self.selected {
                outline(
                    frame.draw_list(),
                    row_rect,
                    self.selection_colour.unwrap_or(0xff00_ff00),
                );
            }
        }
        if let Some(colour) = self.focus_outline {
            let [l, t, r, b] = geometry.rect.map(|value| value as f32);
            let margin = self
                .focus_margin
                .map_or(2.0, |margin| (margin as f32 * scale).round());
            outline(
                frame.draw_list(),
                [l - margin, t - margin, r + margin, b + margin],
                colour,
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Geometry {
    pub rect: Rect,
    pub cell: i32,
    pub advance: i32,
}
