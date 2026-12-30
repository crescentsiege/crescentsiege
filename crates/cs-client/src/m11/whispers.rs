use std::collections::VecDeque;

use cs_formats::{
    layout::{NodeKind, WindowStyle},
    strings::{format::Value, player::fold_case},
};
use cs_profile::engine::hud::{self, HudSettings};
use cs_ui::{
    KeyRoute, NodeId, UiEvent, UiFrame, controls::ControlState, text::TextMetrics, tree::ButtonVisual,
    windows::WindowId,
};

use super::{FrontRuntime, int, slider, text_colour, text_rows};
use crate::session::messages::{ChatChannel, ClientMessage};

const OPEN: &str = "whisper_open";
const FOLDED: &str = "whisper_folded";

#[derive(Default)]
pub(super) struct Whispers {
    pairs: Vec<Pair>,
    suppressed: bool,
    /// NQP-075, CSC-126 (Q-2589): the party request's bar while it stands in the folded stack.
    ask: Option<StackedBar>,
    /// The last place in the order bars joined the stack: each new pair and each showing of the party request's bar
    /// takes the next one.
    joined: u64,
}

/// A bar of the folded stack that is not a whisper pair's: the party request's bar (NQP-075, Q-2589).
struct StackedBar {
    window: WindowId,
    joined: u64,
    dragged: bool,
}

struct Pair {
    name: String,
    open: WindowId,
    bar: WindowId,
    /// When the pair joined the folded stack, in the order `Whispers::joined` counts.
    joined: u64,
    expanded: bool,
    flashing: Option<f64>,
    dragged: bool,
    lines: VecDeque<(String, u32)>,
    scrollback: usize,
    local_echo: VecDeque<String>,
    /// Whether `edit_chat` had the keys when the last frame ended, so this frame's keys went to it (Q-2480).
    had_keys: bool,
}

impl Whispers {
    pub(super) fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }
    pub(super) fn owns(&self, id: WindowId) -> bool {
        self.pairs.iter().any(|pair| pair.open == id)
    }

    fn next_joined(&mut self) -> u64 {
        self.joined = self.joined.saturating_add(1);
        self.joined
    }
}

impl FrontRuntime {
    pub(in crate::front) fn choose_social_whisper(&mut self, name: &str) {
        if name.is_empty() || name.len() > 32 {
            return;
        }
        if let Some(hud) = &self.hud
            && let Err(line) = hud.chat.whisper_access(self.social_text())
        {
            self.hud_line(line, 0xffffff00);
            return;
        }
        if let Some(hud) = &mut self.hud {
            hud.chat.select_partner(name.to_owned());
        }
        if let Some(index) = self.whisper_pair(name, true) {
            self.unfold_whisper(index);
        }
    }

    pub(in crate::front) fn receive_social_whisper(&mut self) {
        let Some(delivery) = self.hud.as_mut().and_then(|hud| hud.chat.take_whisper()) else {
            return;
        };
        let index = if delivery.failure {
            self.whisper_index(&delivery.partner)
        } else {
            self.whisper_pair(&delivery.partner, false)
        };
        let index = index.filter(|&index| {
            self.social
                .whispers
                .pairs
                .get(index)
                .is_some_and(|pair| self.whisper_node(pair.open, "exit_chat").is_some())
        });
        let Some(index) = index else {
            if let Some(hud) = &mut self.hud {
                let text = crate::hud::Text {
                    profile: &self.content.profile,
                    catalog: &self.content.strings,
                    language: &self.options.language,
                };
                hud.fallback_social_whisper(&mut self.ui.windows, text, delivery);
            }
            return;
        };
        let settings = HudSettings::from_profile(&self.content.profile);
        let colour = if delivery.failure {
            delivery.line.colour
        } else if delivery.own {
            int(&self.content.profile, "whisper.own_colour", 0xff80ffffu32)
        } else if self.social.friends.contains(&delivery.partner) {
            settings.whisper_friend_text
        } else {
            settings.whisper_other_text
        };
        if let Some(pair) = self.social.whispers.pairs.get_mut(index) {
            if delivery.own
                && let Some(found) = pair
                    .local_echo
                    .iter()
                    .position(|line| *line == delivery.line.text)
            {
                pair.local_echo.remove(found);
                return;
            }
            if !delivery.own && !delivery.failure && !pair.expanded {
                pair.flashing.get_or_insert(self.time.now);
            }
        }
        self.push_whisper(index, delivery.text, colour);
    }

    fn whisper_index(&self, name: &str) -> Option<usize> {
        let key = fold_case(name);
        self.social
            .whispers
            .pairs
            .iter()
            .position(|pair| fold_case(&pair.name) == key)
    }

    fn whisper_pair(&mut self, name: &str, expanded: bool) -> Option<usize> {
        if let Some(index) = self.whisper_index(name) {
            return Some(index);
        }
        if name.is_empty() {
            return None;
        }
        let nation = self.cursor_nation();
        let max = usize::from(HudSettings::from_profile(&self.content.profile).whisper_max);
        let remove = if self.social.whispers.pairs.len() >= max {
            Some(
                self.social
                    .whispers
                    .pairs
                    .iter()
                    .position(|pair| !pair.expanded)?,
            )
        } else {
            None
        };
        // Windows a behaviour builds from a layout at run time keep the authored drawing order (UIS-028): a
        // reversed copy would draw the background over the bar, the bar over the name and the background over
        // the lines.
        let open = self.ui.windows.instantiate_layout(OPEN, nation)?;
        let Some(bar) = self.ui.windows.instantiate_layout(FOLDED, nation) else {
            self.ui.windows.drop_window(open);
            return None;
        };
        if [open, bar].into_iter().any(|id| {
            self.ui
                .windows
                .window(id)
                .is_none_or(|window| window.tree.root().is_none())
        }) {
            self.ui.windows.drop_window(open);
            self.ui.windows.drop_window(bar);
            return None;
        }
        if self.whisper_node(open, "exit_chat").is_none() {
            self.ui.windows.drop_window(open);
            self.ui.windows.drop_window(bar);
            return None;
        }
        if let Some(index) = remove {
            self.drop_whisper(index);
        }
        let max_input = HudSettings::from_profile(&self.content.profile).chat_max_input;
        if let Some(node) = self.whisper_node(open, "edit_chat")
            && let Some(entry) = self
                .ui
                .windows
                .window_mut(open)
                .and_then(|window| window.tree.node_mut(node))
            && let NodeKind::Entry(spec) = &mut entry.kind
        {
            spec.max_bytes = max_input;
            // CSC-124 (Q-2480): a multi-line entry keeps its wrap, but Enter inserts no line break there (it sends,
            // `whisper_input`), and neither does a pasted one.
            if spec.multi_line
                && let ControlState::Entry(state) = &mut entry.control
            {
                state.newline = Some(String::new());
            }
        }
        if let Some(node) = self.whisper_node(open, "exit_chat")
            && let Some(node) = self
                .ui
                .windows
                .window_mut(open)
                .and_then(|window| window.tree.node_mut(node))
        {
            node.right_click = true;
            // Lines fill the output from its top row (CSC-122).
            if let ControlState::Text(state) = &mut node.control {
                state.rows_from_top = true;
            }
        }
        // Every full window starts with its top-left at the anchor and keeps its place until dragged.
        let anchor = self.whisper_origin();
        self.social_place(open, anchor);
        let index = self.social.whispers.pairs.len();
        let joined = self.social.whispers.next_joined();
        self.social.whispers.pairs.push(Pair {
            name: name.to_owned(),
            open,
            bar,
            joined,
            expanded,
            flashing: (!expanded).then_some(self.time.now),
            dragged: false,
            lines: VecDeque::new(),
            scrollback: 0,
            local_echo: VecDeque::new(),
            had_keys: false,
        });
        self.advance_whispers();
        Some(index)
    }

    fn whisper_node(&self, id: WindowId, path: &str) -> Option<NodeId> {
        let window = self.ui.windows.window(id)?;
        crate::m11::instance_control(&window.tree, &self.content.profile, window.name(), path)
    }

    fn push_whisper(&mut self, index: usize, text: String, colour: u32) {
        let limit = int(&self.content.profile, "whisper.lines", 255usize);
        if let Some(pair) = self.social.whispers.pairs.get_mut(index) {
            while pair.lines.len() >= limit {
                pair.lines.pop_front();
            }
            pair.lines.push_back((text, colour));
            if pair.scrollback != 0 {
                pair.scrollback = pair.scrollback.saturating_add(1);
            }
        }
        self.render_whisper(index, None);
    }

    fn unfold_whisper(&mut self, index: usize) {
        let Some(pair) = self.social.whispers.pairs.get_mut(index) else {
            return;
        };
        pair.expanded = true;
        pair.flashing = None;
        let open = pair.open;
        self.ui.windows.hide_immediately(pair.bar);
        if self.social.whispers.suppressed {
            return;
        }
        self.ui.windows.show(open, true);
        self.ui.windows.focus(open);
        // CSC-124 (Q-2479): a full window shown by choosing a partner (a command, a menu, the friends page) or by
        // `btn_open` gives its input the keyboard focus, so what the player types next is the whisper, not key
        // commands. The chat entry that ran a command closes only its own entry's focus.
        if let Some(entry) = self.whisper_node(open, "edit_chat")
            && let Some(window) = self.ui.windows.window_mut(open)
        {
            window.tree.focus_entry(Some(entry));
        }
    }

    fn fold_whisper(&mut self, index: usize) {
        if let Some(pair) = self.social.whispers.pairs.get_mut(index) {
            pair.expanded = false;
            self.ui.windows.hide_immediately(pair.open);
        }
    }

    fn drop_whisper(&mut self, index: usize) {
        let pair = self.social.whispers.pairs.remove(index);
        self.ui.windows.drop_window(pair.open);
        self.ui.windows.drop_window(pair.bar);
    }

    pub(in crate::front) fn clear_social_whispers(&mut self) {
        for pair in std::mem::take(&mut self.social.whispers.pairs) {
            self.ui.windows.drop_window(pair.open);
            self.ui.windows.drop_window(pair.bar);
        }
    }

    /// The top-left of every new full window and of the first folded bar (CSC-121, CSC-126).
    fn whisper_origin(&self) -> [i32; 2] {
        let settings = HudSettings::from_profile(&self.content.profile);
        let scale = self.ui.windows.scale();
        [
            scale.pixels(settings.whisper_x as i32),
            self.social_viewport()[1] - scale.pixels(settings.whisper_above_bottom as i32),
        ]
    }

    pub(super) fn advance_whispers(&mut self) {
        let hidden = self.input.hud_hidden()
            || self
                .ui
                .windows
                .visible()
                .any(|(_, window)| window.has_style(WindowStyle::HidesOthers));
        self.social.whispers.suppressed = hidden;
        let dragged = self.ui.windows.dragged_window();
        let settings = HudSettings::from_profile(&self.content.profile);
        let period = self.content.profile.float("whisper.flash_period").unwrap_or(1.0);
        let open_colour = int(&self.content.profile, "whisper.open_name_colour", 0xff80ffffu32);
        let friend_colour = self
            .content
            .profile
            .bool("whisper.open_name_friend")
            .unwrap_or(true);
        for index in (0..self.social.whispers.pairs.len()).rev() {
            let Some(pair) = self.social.whispers.pairs.get_mut(index) else {
                continue;
            };
            let (open, bar) = (pair.open, pair.bar);
            if hidden {
                pair.expanded = false;
                self.ui.windows.hide_immediately(open);
                self.ui.windows.hide_immediately(bar);
                continue;
            }
            pair.dragged |= dragged == Some(bar);
            let friend = self.social.friends.contains(&pair.name);
            let name = pair.name.clone();
            let flashing = pair.flashing;
            let expanded = pair.expanded;
            for (id, colour) in [
                (
                    open,
                    if friend && friend_colour {
                        settings.whisper_friend_name
                    } else {
                        open_colour
                    },
                ),
                (
                    bar,
                    if friend {
                        settings.whisper_friend_name
                    } else {
                        settings.whisper_other_name
                    },
                ),
            ] {
                if let Some(node) = self.whisper_node(id, "exit_id")
                    && let Some(node) = self
                        .ui
                        .windows
                        .window_mut(id)
                        .and_then(|window| window.tree.node_mut(node))
                {
                    node.text = Some(name.clone());
                    text_colour(node, colour);
                }
            }
            for id in [open, bar] {
                if let Some(bar) = self.whisper_node(id, "btn_bar")
                    && let Some(window) = self.ui.windows.window_mut(id)
                {
                    let rect = window.tree.node_mut(bar).map(|node| {
                        // The bar has button artwork but uses the root drag gesture. It leaves the presses to the
                        // window without being disabled, so it keeps the look CSC-125 gives it (UIS-030, Q-2474).
                        node.ignores_input = true;
                        node.rect
                    });
                    if let Some(root) = window.tree.root().and_then(|node| window.tree.node_mut(node)) {
                        root.drag = rect;
                    }
                }
            }
            if expanded {
                self.ui.windows.hide_immediately(bar);
                continue;
            }
            self.ui.windows.hide_immediately(open);
            if self
                .ui
                .windows
                .window(bar)
                .is_some_and(|window| !window.accepts_input())
            {
                let focus = self.ui.windows.focused();
                self.ui.windows.show(bar, true);
                if let Some(focus) = focus {
                    self.ui.windows.focus(focus);
                }
            }
            if let Some(node) = self.whisper_node(bar, "btn_bar")
                && let Some(node) = self
                    .ui
                    .windows
                    .window_mut(bar)
                    .and_then(|window| window.tree.node_mut(node))
            {
                node.button_visual = flashing.map_or(ButtonVisual::Normal, |since| {
                    if ((self.time.now - since) / period).floor().rem_euclid(2.0) == 0.0 {
                        ButtonVisual::Pressed
                    } else {
                        ButtonVisual::Disabled
                    }
                });
            }
        }
        if let Some(ask) = &mut self.social.whispers.ask {
            ask.dragged |= dragged == Some(ask.window);
        }
        self.stack_whisper_bars();
    }

    /// NQP-075, CSC-126 (Q-2589): the party request's bar, just shown, joins the folded stack as its newest bar.
    pub(in crate::front) fn stack_party_ask_bar(&mut self, window: WindowId) {
        let joined = self.social.whispers.next_joined();
        self.social.whispers.ask = Some(StackedBar {
            window,
            joined,
            dragged: false,
        });
        self.stack_whisper_bars();
    }

    /// NQP-075, CSC-126 (Q-2589): the party request's bar, hidden, leaves the folded stack; the others close up.
    pub(in crate::front) fn unstack_party_ask_bar(&mut self) {
        if self.social.whispers.ask.take().is_some() {
            self.stack_whisper_bars();
        }
    }

    /// CSC-126: places the shown folded bars, the newest at the bottom (Q-1826): each pair's bar and the party
    /// request's bar (Q-2589), in the order they joined the stack. A bar the player dragged keeps its place and
    /// stands out of the stack.
    fn stack_whisper_bars(&mut self) {
        let whispers = &self.social.whispers;
        let mut bars: Vec<_> = whispers
            .pairs
            .iter()
            .filter(|pair| !pair.expanded && !pair.dragged)
            .map(|pair| (pair.joined, pair.bar))
            .chain(
                whispers
                    .ask
                    .iter()
                    .filter(|ask| !ask.dragged)
                    .map(|ask| (ask.joined, ask.window)),
            )
            .filter(|&(_, bar)| self.ui.windows.window(bar).is_some_and(|window| window.visible()))
            .collect();
        bars.sort_unstable_by_key(|&(joined, _)| std::cmp::Reverse(joined));
        let [mut x, anchor] = self.whisper_origin();
        // The top of the bar placed last in the current column.
        let mut above: Option<i32> = None;
        let mut column_width = 0;
        for (_, bar) in bars {
            let Some(window) = self.ui.windows.window(bar) else {
                continue;
            };
            let [l, t, r, b] = window.rect();
            let mut top = above.map_or(anchor, |above| above - (b - t));
            if top < 0 && column_width > 0 {
                x = x.saturating_add(column_width);
                top = anchor;
                column_width = 0;
            }
            column_width = column_width.max(r - l);
            above = Some(top);
            self.social_place(bar, [x, top]);
        }
    }

    pub(super) fn whisper_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        for index in (0..self.social.whispers.pairs.len()).rev() {
            let Some(pair) = self.social.whispers.pairs.get(index) else {
                continue;
            };
            let (open, bar, had_keys) = (pair.open, pair.bar, pair.had_keys);
            let clicked = |id, path| {
                self.whisper_node(id, path)
                    .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
            };
            if !pair.expanded {
                if clicked(bar, "btn_open") {
                    self.unfold_whisper(index);
                }
                continue;
            }
            if escape == Some(open) || clicked(open, "btn_hide") {
                self.fold_whisper(index);
                continue;
            }
            if clicked(open, "btn_close") {
                self.drop_whisper(index);
                continue;
            }
            let Some(entry) = self.whisper_node(open, "edit_chat") else {
                continue;
            };
            let is_submit = clicked(open, "btn_chat")
                || frame.events.contains(&UiEvent::Submit { node: entry })
                || self.ui.windows.focused() == Some(open) && super::unhandled_enter(frame)
                || had_keys && self.multi_line_whisper_enter(open, entry, frame);
            let is_window_click = frame.input.left.press
                && self.ui.windows.focused() == Some(open)
                && frame.input.cursor.is_some_and(|point| {
                    self.ui
                        .windows
                        .window(open)
                        .is_some_and(|window| window.claims_pointer(point))
                })
                && self.whisper_node(open, "btn_bar").is_none_or(|node| {
                    frame.input.cursor.is_none_or(|point| {
                        self.ui
                            .windows
                            .window(open)
                            .and_then(|window| window.tree.node(node))
                            .is_none_or(|node| !node.hit_test(point))
                    })
                });
            self.render_whisper(index, Some(frame));
            if is_submit {
                self.submit_whisper(index, entry);
            } else if is_window_click && let Some(window) = self.ui.windows.window_mut(open) {
                window.tree.focus_entry(Some(entry));
            }
            self.copy_whisper_line(index, entry, frame);
        }
        // Read at the next frame: a window shown this frame (by a command whose Enter the chat entry took, say) has
        // not had the keys yet, so that Enter is not its own.
        for index in 0..self.social.whispers.pairs.len() {
            let had_keys = self.social.whispers.pairs.get(index).is_some_and(|pair| {
                pair.expanded
                    && self.ui.windows.keyboard_target() == Some(pair.open)
                    && self.whisper_node(pair.open, "edit_chat").is_some_and(|entry| {
                        self.ui
                            .windows
                            .window(pair.open)
                            .is_some_and(|window| window.tree.focused_entry() == Some(entry))
                    })
            });
            if let Some(pair) = self.social.whispers.pairs.get_mut(index) {
                pair.had_keys = had_keys;
            }
        }
        self.advance_whispers();
    }

    /// CSC-124 (Q-2480): Enter in a focused multi-line `edit_chat` sends, as in a single-line one. The entry takes the
    /// key (UIS-034) and reports no `enter` of its own, inserting nothing ([`Self::whisper_pair`]); a layout with
    /// such an entry may have no `btn_chat`. The caller also requires that the entry had the keys when the frame
    /// began (`Pair::had_keys`).
    fn multi_line_whisper_enter(&self, open: WindowId, entry: NodeId, frame: &UiFrame) -> bool {
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
        let Some(window) = self.ui.windows.window(open) else {
            return false;
        };
        let multi_line = window
            .tree
            .node(entry)
            .is_some_and(|node| matches!(&node.kind, NodeKind::Entry(spec) if spec.multi_line));
        multi_line
            && window.tree.focused_entry() == Some(entry)
            && self.ui.windows.keyboard_target() == Some(open)
            && frame
                .input
                .keyboard
                .iter()
                .zip(&frame.key_routes)
                .any(|(event, route)| {
                    *route == KeyRoute::Ui
                        && matches!(event, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed
                            && !key.synthetic
                            && key.logical == LogicalKey::Named(NamedKey::Enter))
                })
    }

    fn submit_whisper(&mut self, index: usize, entry: NodeId) {
        let Some(pair) = self.social.whispers.pairs.get(index) else {
            return;
        };
        let (name, open) = (pair.name.clone(), pair.open);
        let Some(window) = self.ui.windows.window_mut(open) else {
            return;
        };
        let Some(input) = window
            .tree
            .node_mut(entry)
            .and_then(|node| node.text.take())
            .filter(|input| !input.is_empty())
        else {
            let focus = (window.tree.focused_entry() != Some(entry)).then_some(entry);
            window.tree.focus_entry(focus);
            return;
        };
        if self.run_social_command(&input, false) {
            return;
        }
        if let Some(hud) = &self.hud
            && let Err(line) = hud.chat.whisper_access(self.social_text())
        {
            self.hud_line(line, 0xffffff00);
            return;
        }
        if input.trim().is_empty()
            || !self.chat_send(ClientMessage::ChatSend {
                channel: ChatChannel::Whisper,
                to: Some(name),
                text: input.clone(),
            })
        {
            return;
        }
        // The server's echo carries the chat form; the window shows the text alone (CSC-122).
        let echo = self.social_chat_line(self.social_name(), &input);
        if let Some(pair) = self.social.whispers.pairs.get_mut(index) {
            if pair.local_echo.len() >= 64 {
                pair.local_echo.pop_front();
            }
            pair.local_echo.push_back(echo);
        }
        self.push_whisper(
            index,
            input,
            int(&self.content.profile, "whisper.own_colour", 0xff80ffffu32),
        );
    }

    fn copy_whisper_line(&mut self, index: usize, entry: NodeId, frame: &UiFrame) {
        let Some(pair) = self.social.whispers.pairs.get(index) else {
            return;
        };
        let Some(output) = self.whisper_node(pair.open, "exit_chat") else {
            return;
        };
        if !frame.events.contains(&UiEvent::RightClick { node: output }) {
            return;
        }
        let Some(cursor) = frame.input.cursor else { return };
        let Some(window) = self.ui.windows.window_mut(pair.open) else {
            return;
        };
        if window.tree.focused_entry() != Some(entry) {
            return;
        }
        let scale = window.tree.scale().factor() as f32;
        let Some(node) = window.tree.node(output) else {
            return;
        };
        let (NodeKind::Text(spec), ControlState::Text(state)) = (&node.kind, &node.control) else {
            return;
        };
        let advance = self
            .controls
            .text_metrics()
            .measure(&spec.font, scale, "M")
            .line_height
            .max(1.0);
        let row = ((cursor.y - f64::from(node.rect[1])) / f64::from(advance)).max(0.0) as usize;
        let text = state
            .rows
            .as_ref()
            .and_then(|rows| rows.get(row))
            .map(|(line, _)| line.clone());
        if let Some(input) = window.tree.node_mut(entry) {
            input.text = text;
        }
    }

    fn render_whisper(&mut self, index: usize, frame: Option<&UiFrame>) {
        let Some(pair) = self.social.whispers.pairs.get(index) else {
            return;
        };
        let id = pair.open;
        let (Some(output), Some(window)) = (self.whisper_node(id, "exit_chat"), self.ui.windows.window(id))
        else {
            return;
        };
        let scrollbar = self.whisper_node(id, "scroll");
        let scroll_slider = scrollbar.and_then(|node| slider(&window.tree, node));
        let Some(node) = window.tree.node(output) else {
            return;
        };
        let NodeKind::Text(spec) = &node.kind else { return };
        let scale = window.tree.scale().factor() as f32;
        let cell = self
            .controls
            .text_metrics()
            .measure(&spec.font, scale, "M")
            .line_height
            .max(1.0);
        let visible = (((node.rect[3] - node.rect[1]) as f32 / cell) as usize)
            .max(1)
            .min(int(&self.content.profile, "whisper.display_lines", 100usize));
        let wheel = frame
            .filter(|frame| {
                frame
                    .input
                    .cursor
                    .is_some_and(|point| window.tree.hit_root(point))
            })
            .map_or(0.0, |frame| frame.input.wheel[1] + frame.camera_wheel[1]);
        let max = pair.lines.len().saturating_sub(visible);
        let Some(pair) = self.social.whispers.pairs.get_mut(index) else {
            return;
        };
        let slider_value = frame.and_then(|frame| {
            frame.events.iter().find_map(|event| match event {
                UiEvent::ValueChanged { node, value } if Some(*node) == scroll_slider => {
                    Some(max.saturating_sub((*value).max(0) as usize))
                }
                _ => None,
            })
        });
        pair.scrollback = slider_value
            .unwrap_or_else(|| {
                pair.scrollback
                    .saturating_add_signed(if wheel > 0.0 { 1 } else { -isize::from(wheel < 0.0) })
            })
            .min(max);
        let end = pair.lines.len() - pair.scrollback;
        let first = end.saturating_sub(visible);
        if let Some(window) = self.ui.windows.window_mut(id) {
            if let Some(output) = window.tree.node_mut(output) {
                text_rows(output, pair.lines.iter().skip(first).take(visible).cloned());
            }
            if let Some(node) = scroll_slider.and_then(|id| window.tree.node_mut(id))
                && let ControlState::Slider(slider) = &mut node.control
            {
                slider.page = visible as i32;
                slider.set(0, max as i32, (max - pair.scrollback) as i32);
            }
        }
    }

    pub(super) fn run_social_command(&mut self, value: &str, add_prefix: bool) -> bool {
        let prefix = hud::chat_command_prefix(&self.content.profile);
        let line = if add_prefix {
            format!("{prefix}{value}")
        } else if value.starts_with(prefix) {
            value.to_owned()
        } else {
            return false;
        };
        if let Some(command) = self
            .hud
            .as_ref()
            .and_then(|hud| hud.chat.parse(self.social_text(), &line, self.hud_player()))
        {
            self.chat_action(command);
        }
        true
    }

    pub(super) fn social_chat_line(&self, name: &str, text: &str) -> String {
        self.social_text().format(
            hud::HudString::ChatLine.id(),
            &[("name", Value::Text(name)), ("text", Value::Text(text))],
        )
    }
}

#[cfg(test)]
#[path = "whisper_tests.rs"]
mod tests;
