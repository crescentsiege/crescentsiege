//! Scrollback stores messages. Scrolling, fading and hit testing use wrapped display rows.

use std::{collections::VecDeque, ops::Range};

use cs_formats::layout::{Font, NodeKind};
use cs_ui::{
    NodeId,
    controls::{ControlState, list::Row},
    text::TextMetrics,
    tree::UiTree,
};

use super::super::Line;

#[derive(Debug)]
struct Message {
    channel: Option<usize>,
    sender: Option<String>,
    line: Line,
    at: f64,
    serial: u64,
    rows: Vec<Range<usize>>,
}

#[derive(Debug, Default)]
pub(super) struct Output {
    messages: VecDeque<Message>,
    serial: u64,
    // None follows the live end. A scrolled position stays on its message when new lines arrive.
    anchor: Option<(u64, usize)>,
    layout: Option<(Font, f32, f32)>,
    hits: Vec<Option<String>>,
    cell: f32,
    wheel: f32,
}

impl Output {
    pub fn lines(&self) -> impl Iterator<Item = &Line> {
        self.messages.iter().map(|message| &message.line)
    }

    pub fn push(
        &mut self,
        channel: Option<usize>,
        sender: Option<String>,
        line: Line,
        at: f64,
        limit: usize,
    ) {
        if limit == 0 {
            return;
        }
        if self.messages.len() == limit {
            self.messages.pop_front();
        }
        self.serial = self.serial.wrapping_add(1);
        self.messages.push_back(Message {
            channel,
            sender,
            line,
            at,
            serial: self.serial,
            rows: Vec::new(),
        });
    }

    pub fn follow(&mut self) {
        self.anchor = None;
    }

    pub fn sender_at(&self, bottom: i32, y: f64) -> Option<&str> {
        if self.cell <= 0.0 || y >= f64::from(bottom) {
            return None;
        }
        let row = ((f64::from(bottom) - y) / f64::from(self.cell)).ceil() as usize;
        self.hits
            .iter()
            .rev()
            .nth(row.checked_sub(1)?)
            .and_then(Option::as_deref)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "render one bound output with its current view and scroll input"
    )]
    pub fn render(
        &mut self,
        tree: &mut UiTree,
        output: NodeId,
        slider: Option<NodeId>,
        metrics: &mut impl TextMetrics,
        time: f64,
        fade: Option<(f64, f64)>,
        visible: impl Fn(Option<usize>) -> bool,
        slider_value: Option<i32>,
        wheel: f32,
    ) {
        let Some(node) = tree.node(output) else { return };
        let font = match &node.kind {
            NodeKind::Text(spec) => spec.font.clone(),
            NodeKind::List { font, .. } => font.clone(),
            _ => return,
        };
        let [left, top, right, bottom] = node.rect;
        let scale = tree.scale().factor() as f32;
        let width = right.saturating_sub(left).max(0) as f32;
        let layout = (font.clone(), scale, width);
        if self.layout.as_ref() != Some(&layout) {
            for message in &mut self.messages {
                message.rows.clear();
            }
            self.cell = metrics.measure(&font, scale, " ").line_height;
            self.layout = Some(layout);
        }
        // Fontless headless layouts still expose logical rows to their control state.
        let cell = if self.cell > 0.0 {
            self.cell
        } else {
            (font.size * scale).max(1.0)
        };
        let count = (bottom.saturating_sub(top).max(0) as f32 / cell).floor() as usize;
        let mut rows = Vec::new();
        for message in &mut self.messages {
            if !visible(message.channel) {
                continue;
            }
            let opacity = fade.map_or(1.0, |(age, fade)| {
                let remaining = age - (time - message.at).max(0.0);
                if remaining <= 0.0 {
                    0.0
                } else if fade <= 0.0 {
                    1.0
                } else {
                    (remaining / fade).min(1.0)
                }
            });
            if opacity <= 0.0 {
                continue;
            }
            if message.rows.is_empty() {
                message.rows = wrap(&message.line.text, metrics, &font, scale, width, 2);
            }
            let [a, r, g, b] = message.line.colour.to_be_bytes();
            let colour = u32::from_be_bytes([(f64::from(a) * opacity).round() as u8, r, g, b]);
            for (index, range) in message.rows.iter().enumerate() {
                if let Some(text) = message.line.text.get(range.clone()) {
                    rows.push(((message.serial, index), text, colour, message.sender.as_deref()));
                }
            }
        }
        let max = rows.len().saturating_sub(count);
        let current = self.anchor.map_or(max, |anchor| {
            rows.partition_point(|(key, ..)| *key < anchor).min(max)
        });
        if wheel.is_finite() {
            self.wheel -= wheel;
        }
        let delta = self.wheel.trunc();
        self.wheel = self.wheel.fract();
        let first = slider_value
            .map_or(current, |value| value.max(0) as usize)
            .saturating_add_signed(delta as isize)
            .min(max);
        self.anchor = (first < max)
            .then(|| rows.get(first).map(|(key, ..)| *key))
            .flatten();
        if let Some(ControlState::Slider(state)) = slider
            .and_then(|id| tree.node_mut(id))
            .map(|node| &mut node.control)
        {
            state.page = count.min(i32::MAX as usize) as i32;
            state.set(
                0,
                max.min(i32::MAX as usize) as i32,
                first.min(i32::MAX as usize) as i32,
            );
        }
        let shown = rows.into_iter().skip(first).take(count).collect::<Vec<_>>();
        self.hits = shown
            .iter()
            .map(|(_, _, _, who)| who.map(str::to_owned))
            .collect();
        self.cell = cell;
        let Some(node) = tree.node_mut(output) else { return };
        match &mut node.control {
            ControlState::Text(state) => {
                state.rows = Some(
                    shown
                        .into_iter()
                        .map(|(_, text, colour, _)| (text.to_owned(), colour))
                        .collect(),
                );
            }
            ControlState::List(state) => {
                state.set_rows(
                    shown
                        .into_iter()
                        .map(|(_, text, colour, _)| Row {
                            text: text.to_owned(),
                            colour,
                            tooltip: None,
                        })
                        .collect(),
                );
                state.set_first_row(0);
            }
            _ => {}
        }
    }
}

pub(in crate::hud) fn wrap(
    value: &str,
    metrics: &mut impl TextMetrics,
    font: &Font,
    scale: f32,
    width: f32,
    max_rows: usize,
) -> Vec<Range<usize>> {
    cs_ui::controls::text::plain_line_ranges(metrics, font, scale, value, width)
        .into_iter()
        .take(max_rows)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_ui::text::{TextMeasurement, WrapMode};

    struct Width(WrapMode);
    impl TextMetrics for Width {
        fn measure(&mut self, _: &Font, _: f32, text: &str) -> TextMeasurement {
            TextMeasurement {
                width: text.chars().count() as f32,
                ..Default::default()
            }
        }
        fn wrap_mode(&self) -> WrapMode {
            self.0
        }
    }

    #[test]
    fn chat_wrap_uses_control_policy_and_caps_the_message_at_two_rows() {
        let font = Font {
            role: "ui".into(),
            size: 12.0,
            bold: false,
            italic: false,
        };
        let text = "one two three four";
        let rows = |mode| {
            wrap(text, &mut Width(mode), &font, 1.0, 6.0, 2)
                .into_iter()
                .filter_map(|range| text.get(range))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(WrapMode::Plain), ["one", "two"]);
        assert_eq!(rows(WrapMode::Carry), ["one ", "two "]);
    }
}
