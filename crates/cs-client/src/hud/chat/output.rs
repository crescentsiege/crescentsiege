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
    /// GM-015: a line of no channel that tabs and filters never hide.
    fixed: bool,
    sender: Option<String>,
    line: Line,
    /// HUD-109 (Q-2401): the information group the line belongs to; 0 in the chat output.
    group: usize,
    at: f64,
    serial: u64,
    rows: Vec<Range<usize>>,
}

#[derive(Debug, Default)]
pub(super) struct Output {
    messages: VecDeque<Message>,
    serial: u64,
    // None follows the live end. A scrolled-up position stays on the display line at the output's bottom when new
    // lines arrive.
    anchor: Option<(u64, usize)>,
    // The position the last render set, kept by number when the lines are wrapped again (HUD-106, HUD-108).
    position: usize,
    layout: Option<(Font, f32, f32)>,
    hits: Vec<Option<String>>,
    cell: f32,
    wheel: f32,
    /// HUD-109 (Q-2401): the groups the chosen information tab shows, or `None` for every line.
    groups: Option<Vec<usize>>,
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
        self.push_in(channel, sender, line, at, limit, 0);
    }

    /// [Self::push] for a line of information group `group` (HUD-109, Q-2401): the output keeps `limit` lines of each
    /// group, so the oldest line of the same group goes first.
    pub fn push_in(
        &mut self,
        channel: Option<usize>,
        sender: Option<String>,
        line: Line,
        at: f64,
        limit: usize,
        group: usize,
    ) {
        if limit == 0 {
            return;
        }
        if self
            .messages
            .iter()
            .filter(|message| message.group == group)
            .count()
            >= limit
            && let Some(oldest) = self.messages.iter().position(|message| message.group == group)
        {
            self.messages.remove(oldest);
        }
        self.serial = self.serial.wrapping_add(1);
        self.messages.push_back(Message {
            channel,
            fixed: false,
            sender,
            line,
            group,
            at,
            serial: self.serial,
            rows: Vec::new(),
        });
    }

    /// GM-015: a line of no channel and no sender that tabs and filters never hide.
    pub fn push_fixed(&mut self, line: Line, at: f64, limit: usize) {
        self.push(None, None, line, at, limit);
        if let Some(message) = self.messages.back_mut() {
            message.fixed = true;
        }
    }

    pub fn follow(&mut self) {
        self.anchor = None;
    }

    /// HUD-109 (Q-2401): render only the lines of `groups`, or every line with `None`.
    pub fn show_groups(&mut self, groups: Option<Vec<usize>>) {
        self.groups = groups;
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
        let rewrapped = self.layout.as_ref() != Some(&layout);
        if rewrapped {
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
            if !message.fixed
                && (!visible(message.channel)
                    || self
                        .groups
                        .as_ref()
                        .is_some_and(|groups| !groups.contains(&message.group)))
            {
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
                // HUD-106 caps a chat line at two rows; a GM answer line takes every row its text needs (Q-2270).
                let max_rows = if message.fixed { usize::MAX } else { 2 };
                message.rows = wrap(&message.line.text, metrics, &font, scale, width, max_rows);
            }
            let [a, r, g, b] = message.line.colour.to_be_bytes();
            let colour = u32::from_be_bytes([(f64::from(a) * opacity).round() as u8, r, g, b]);
            for (index, range) in message.rows.iter().enumerate() {
                if let Some(text) = message.line.text.get(range.clone()) {
                    rows.push(((message.serial, index), text, colour, message.sender.as_deref()));
                }
            }
        }
        // HUD-106 (Q-2077): the range is 0 ..= max(D - 1, 0) over all D display lines, whether or not they fit, and
        // position p puts display line p on the output's bottom display line.
        let max = rows.len().saturating_sub(1);
        let current = match self.anchor {
            None => max,
            // A resize wraps the lines again: a scrolled-up view keeps its position by number, clamped.
            Some(_) if rewrapped => self.position.min(max),
            Some(anchor) => rows.partition_point(|(key, ..)| *key < anchor).min(max),
        };
        if wheel.is_finite() {
            self.wheel -= wheel;
        }
        let delta = self.wheel.trunc();
        self.wheel = self.wheel.fract();
        let position = slider_value
            .map_or(current, |value| value.max(0) as usize)
            .saturating_add_signed(delta as isize)
            .min(max);
        self.position = position;
        self.anchor = (position < max)
            .then(|| rows.get(position).map(|(key, ..)| *key))
            .flatten();
        if let Some(ControlState::Slider(state)) = slider
            .and_then(|id| tree.node_mut(id))
            .map(|node| &mut node.control)
        {
            // UIS-038: the bar only clamps; with D <= 1 the range is 0 ..= 0 and the thumb stays put (UIS-037).
            state.page = count.min(i32::MAX as usize) as i32;
            state.set(
                0,
                max.min(i32::MAX as usize) as i32,
                position.min(i32::MAX as usize) as i32,
            );
        }
        let first = (position + 1).saturating_sub(count);
        let shown = rows
            .into_iter()
            .take(position + 1)
            .skip(first)
            .collect::<Vec<_>>();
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
    use cs_ui::{
        controls::Controls,
        draw::UiDrawList,
        placement::UiScale,
        text::{TextEngine, TextMeasurement, WrapMode},
    };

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

    /// Ten pixels a character and a ten-pixel display line.
    struct Cells;
    impl TextMetrics for Cells {
        fn measure(&mut self, _: &Font, _: f32, text: &str) -> TextMeasurement {
            TextMeasurement {
                width: text.chars().count() as f32 * 10.0,
                line_height: 10.0,
                ..Default::default()
            }
        }
        fn wrap_mode(&self) -> WrapMode {
            WrapMode::Plain
        }
    }

    /// An output three display lines high and ten characters wide, beside a vertical slider whose 8 px thumb the
    /// layout draws halfway down its 40 px track.
    const LAYOUT: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
        [[root.children]]\nid='text0'\nkind='text'\nfont={role='ui',size=12}\nrect=[0,0,100,30]\n\
        [[root.children]]\nid='scroll'\nkind='slider'\nrect=[100,0,108,40]\nvertical=true\n\
        [[root.children.children]]\nkind='image'\nid='track'\nrect=[0,0,8,40]\nrole=0\ntexture='ui/track.png'\nuv=[0,0,8,8]\n\
        [[root.children.children]]\nkind='image'\nid='thumb'\nrect=[0,16,8,24]\nrole=1\ntexture='ui/thumb.png'\nuv=[0,0,8,8]\n";
    const LAYOUT_THUMB: [f32; 4] = [100.0, 16.0, 108.0, 24.0];
    const BOTTOM_THUMB: [f32; 4] = [100.0, 32.0, 108.0, 40.0];

    struct Fixture {
        tree: UiTree,
        text: NodeId,
        slider: NodeId,
        output: Output,
        only: Option<String>,
    }

    impl Fixture {
        fn new() -> Self {
            let layout = cs_formats::layout::read(LAYOUT.as_bytes()).unwrap();
            let tree = UiTree::new(&layout.root, UiScale::default());
            let [text, slider] = ["text0", "scroll"].map(|id| tree.find([id]).unwrap());
            Self {
                tree,
                text,
                slider,
                output: Output::default(),
                only: None,
            }
        }

        fn push(&mut self, text: &str) {
            self.output.push(
                None,
                Some(text.to_owned()),
                Line {
                    text: text.to_owned(),
                    colour: 0xffffffff,
                },
                0.0,
                255,
            );
        }

        fn lines(&mut self, texts: impl IntoIterator<Item = String>) {
            for text in texts {
                self.push(&text);
            }
        }

        /// Renders one frame with a scroll bar value and wheel notches, and returns the rows shown, top to bottom.
        fn render(&mut self, bar: Option<i32>, wheel: f32) -> Vec<String> {
            let only = self.only.clone();
            let shown = |channel: Option<usize>| only.is_none() || channel.is_some();
            self.output.render(
                &mut self.tree,
                self.text,
                Some(self.slider),
                &mut Cells,
                0.0,
                None,
                shown,
                bar,
                wheel,
            );
            let ControlState::Text(state) = &self.tree.node(self.text).unwrap().control else {
                panic!("text output")
            };
            state
                .rows
                .iter()
                .flatten()
                .map(|(text, _)| text.clone())
                .collect()
        }

        fn value(&self) -> i32 {
            let ControlState::Slider(state) = &self.tree.node(self.slider).unwrap().control else {
                panic!("slider")
            };
            state.value()
        }

        /// Where the slider draws its thumb.
        fn thumb(&self) -> [f32; 4] {
            let text = TextEngine::new(Default::default(), |_| None).unwrap();
            let mut controls = Controls::new(text, Default::default());
            let mut list = UiDrawList::default();
            controls
                .draw_control_tree(&self.tree, self.slider, &[], &mut list)
                .unwrap();
            list.quads
                .iter()
                .find(|quad| quad.texture.asset_id() == Some("ui/thumb.png"))
                .unwrap()
                .rect
        }

        fn resize(&mut self, width: i32) {
            self.tree.node_mut(self.text).unwrap().rect = [0, 0, width, 30];
        }
    }

    // GM-015 (Q-2266): a GM answer's lines belong to no channel, so a filter or tab that hides every channel's lines
    // (and the channel-less system lines) still shows them, in order.
    #[test]
    fn t_gm_03_answer_lines_show_with_every_channel_and_tab_filtered_out() {
        let mut fixture = Fixture::new();
        fixture
            .output
            .push(Some(0), Some("Rowan".into()), line("say line"), 0.0, 50);
        fixture.output.push(None, None, line("system line"), 0.0, 50);
        fixture.output.push_fixed(line("answer one"), 0.0, 50);
        fixture.output.push_fixed(line("answer two"), 0.0, 50);
        fixture.output.render(
            &mut fixture.tree,
            fixture.text,
            Some(fixture.slider),
            &mut Cells,
            0.0,
            None,
            |_| false,
            None,
            0.0,
        );
        let ControlState::Text(state) = &fixture.tree.node(fixture.text).unwrap().control else {
            panic!("text output")
        };
        let rows: Vec<_> = state
            .rows
            .iter()
            .flatten()
            .map(|(text, _)| text.clone())
            .collect();
        assert_eq!(rows, ["answer one", "answer two"]);
    }

    // GM-015 (Q-2270): a GM answer line is not cut at chat's two rows; it takes every row its text needs, and the
    // view scrolls through them. An ordinary line of the same text keeps two.
    #[test]
    fn t_gm_03_an_answer_line_takes_every_row_it_needs_and_scrolls() {
        let mut ui = Fixture::new();
        let long = "one two three four five six seven eight";
        ui.output.push_fixed(line(long), 0.0, 50);
        // The newest rows show; scrolling from the top reaches every row, which together hold the whole text.
        let newest = ui.render(None, 0.0);
        let last = ui.value();
        assert!(last >= 2, "{last}");
        let rows: Vec<_> = (0..=last)
            .map(|position| ui.render(Some(position), 0.0).last().cloned().unwrap())
            .collect();
        assert_eq!(
            rows.join(" ").split_whitespace().collect::<Vec<_>>().join(" "),
            long
        );
        assert_eq!(newest, rows[rows.len() - 3..]);

        let mut chat = Fixture::new();
        chat.push(long);
        assert_eq!(chat.render(None, 0.0), ["one two", "three four"]);
    }

    // HUD-109 (Q-2401): the scrollback counts each information group on its own, so a busy group drops only its own
    // oldest line; a tab's groups show only their lines, in order, and with no groups every line shows.
    #[test]
    fn hud_109_q2401_each_group_keeps_its_own_scrollback_and_a_tab_shows_its_groups() {
        let mut ui = Fixture::new();
        for (text, group) in [("a1", 0), ("b1", 1), ("a2", 0), ("a3", 0), ("b2", 1), ("c1", 2)] {
            ui.output.push_in(None, None, line(text), 0.0, 2, group);
        }
        let lines: Vec<_> = ui.output.lines().map(|line| line.text.as_str()).collect();
        assert_eq!(lines, ["b1", "a2", "a3", "b2", "c1"]);
        ui.output.show_groups(Some(vec![1]));
        assert_eq!(ui.render(None, 0.0), ["b1", "b2"]);
        ui.output.show_groups(Some(vec![2, 0]));
        assert_eq!(ui.render(None, 0.0), ["a2", "a3", "c1"]);
        ui.output.show_groups(None);
        assert_eq!(ui.render(None, 0.0), ["a3", "b2", "c1"]);
    }

    fn line(text: &str) -> Line {
        Line {
            text: text.into(),
            colour: 0xffff_ffff,
        }
    }

    fn numbered(range: Range<usize>) -> impl Iterator<Item = String> {
        range.map(|i| format!("l{i}"))
    }

    // HUD-106, UIS-037, UIS-038 (Q-2077): with no line or one display line the range is 0 ..= 0 and the thumb stays
    // where the layout draws it; from the second display line the range is 0 ..= D - 1 and the newest line, at the
    // bottom, puts the thumb at the bottom of its track even while every line fits. Position 0 then puts the oldest
    // line on the bottom display line. With no display line shown again the thumb keeps its last place.
    #[test]
    fn hud_106_q2077_one_display_line_keeps_the_layout_thumb_and_two_put_it_at_the_bottom() {
        let mut ui = Fixture::new();
        assert!(ui.render(None, 0.0).is_empty());
        assert_eq!((ui.value(), ui.thumb()), (0, LAYOUT_THUMB));
        ui.push("l0");
        assert_eq!(ui.render(None, 0.0), ["l0"]);
        assert_eq!((ui.value(), ui.thumb()), (0, LAYOUT_THUMB));
        ui.push("l1");
        assert_eq!(ui.render(None, 0.0), ["l0", "l1"]);
        assert_eq!((ui.value(), ui.thumb()), (1, BOTTOM_THUMB));
        assert_eq!(ui.render(Some(0), 0.0), ["l0"]);
        assert_eq!((ui.value(), ui.thumb()), (0, [100.0, 0.0, 108.0, 8.0]));
        assert_eq!(ui.render(Some(1), 0.0), ["l0", "l1"]);
        ui.only = Some("none".into());
        assert!(ui.render(None, 0.0).is_empty());
        assert_eq!((ui.value(), ui.thumb()), (0, BOTTOM_THUMB));
    }

    // HUD-106 (Q-2077): following, the position is D - 1 with D counting every kept display line, not only those
    // that fit, and a line wider than the output counts two.
    #[test]
    fn hud_106_q2077_following_puts_position_at_the_last_display_line_and_a_wrapped_line_counts_two() {
        let mut ui = Fixture::new();
        ui.lines(numbered(0..10));
        assert_eq!(ui.render(None, 0.0), ["l7", "l8", "l9"]);
        assert_eq!((ui.value(), ui.thumb()), (9, BOTTOM_THUMB));
        ui.push("long line wraps");
        assert_eq!(ui.render(None, 0.0), ["l9", "long line", "wraps"]);
        assert_eq!((ui.value(), ui.thumb()), (11, BOTTOM_THUMB));
        assert_eq!(ui.render(Some(10), 0.0), ["l8", "l9", "long line"]);
        assert_eq!(ui.render(Some(9), 0.0), ["l7", "l8", "l9"]);
    }

    // HUD-106, UIS-038 (Q-2077): a scrolled-up view holds its position and rows when lines arrive while the range
    // grows; the bar and the wheel move it by display lines, and reaching the maximum follows new lines again.
    #[test]
    fn hud_106_q2077_a_scrolled_up_view_holds_while_the_range_grows_and_bar_and_wheel_scroll_by_lines() {
        let mut ui = Fixture::new();
        ui.lines(numbered(0..10));
        ui.render(None, 0.0);
        assert_eq!(ui.render(Some(4), 0.0), ["l2", "l3", "l4"]);
        assert_eq!((ui.value(), ui.thumb()), (4, [100.0, 14.0, 108.0, 22.0]));
        ui.lines(numbered(10..12));
        assert_eq!(ui.render(None, 0.0), ["l2", "l3", "l4"]);
        assert_eq!((ui.value(), ui.thumb()), (4, [100.0, 12.0, 108.0, 20.0]));
        assert_eq!(ui.render(None, 1.0), ["l1", "l2", "l3"]);
        assert_eq!(ui.value(), 3);
        assert_eq!(ui.render(None, -2.0), ["l3", "l4", "l5"]);
        assert_eq!(ui.value(), 5);
        assert_eq!(ui.render(None, 10.0), ["l0"]);
        assert_eq!(ui.value(), 0);
        assert_eq!(ui.render(Some(11), 0.0), ["l9", "l10", "l11"]);
        ui.push("l12");
        assert_eq!(ui.render(None, 0.0), ["l10", "l11", "l12"]);
        assert_eq!((ui.value(), ui.thumb()), (12, BOTTOM_THUMB));
    }

    // HUD-106, HUD-108 (Q-2077): a resize wraps the lines again and a scrolled-up view keeps its position by number,
    // clamped to the new range. A following view keeps following.
    #[test]
    fn hud_106_q2077_a_resize_keeps_the_position_clamped() {
        let mut ui = Fixture::new();
        ui.lines((0..5).map(|i| format!("line{i} wraps")));
        assert_eq!(ui.render(None, 0.0), ["wraps", "line4", "wraps"]);
        assert_eq!(ui.value(), 9);
        assert_eq!(ui.render(Some(3), 0.0), ["wraps", "line1", "wraps"]);
        ui.resize(200);
        assert_eq!(
            ui.render(None, 0.0),
            ["line1 wraps", "line2 wraps", "line3 wraps"]
        );
        assert_eq!((ui.value(), ui.thumb()), (3, [100.0, 24.0, 108.0, 32.0]));
        ui.resize(100);
        assert_eq!(ui.render(None, 0.0), ["wraps", "line1", "wraps"]);
        assert_eq!(ui.value(), 3);
        assert_eq!(ui.render(Some(8), 0.0), ["line3", "wraps", "line4"]);
        ui.resize(200);
        assert_eq!(
            ui.render(None, 0.0),
            ["line2 wraps", "line3 wraps", "line4 wraps"]
        );
        assert_eq!((ui.value(), ui.thumb()), (4, BOTTOM_THUMB));
        ui.resize(100);
        assert_eq!(ui.render(None, 0.0), ["wraps", "line4", "wraps"]);
        assert_eq!((ui.value(), ui.thumb()), (9, BOTTOM_THUMB));
    }
}
