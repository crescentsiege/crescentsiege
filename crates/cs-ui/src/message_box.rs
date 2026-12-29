//! Message boxes (UIS-051, UIS-052).

/// The registry window whose layout every posted message box is built from.
pub const WINDOW: &str = "message_box";

/// A button answer from a message box (UIS-051).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxAnswer {
    Ok,
    Yes,
    No,
    Cancel,
}

use cs_formats::layout::NodeKind;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    UiBehaviour, UiEvent, UiPlatform,
    controls::{ButtonPass, ControlState, HoverRule},
    input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey, NamedKey, TextEvent, UiInput},
    tree::{ButtonVisual, NodeId, UiTree},
    windows::{WindowId, WindowManager},
};

/// Where a posted box sits (UIS-051, IWN-088).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BoxPlacement {
    /// UIS-051: the shared box, centred on the screen; posting shows `entry` only for a prompt.
    #[default]
    Screen,
    /// IWN-088 (Q-2021): a window's own box, centred on that window when posted and again whenever the window moves.
    /// Unless the box is a prompt, posting leaves `entry` as the layout authors it.
    Window(WindowId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BoxStyle {
    Ok,
    YesNo,
    OkCancel,
    Cancel,
    #[default]
    None,
}

impl BoxStyle {
    fn answers(self) -> &'static [BoxAnswer] {
        match self {
            Self::Ok => &[BoxAnswer::Ok],
            Self::YesNo => &[BoxAnswer::Yes, BoxAnswer::No],
            Self::OkCancel => &[BoxAnswer::Ok, BoxAnswer::Cancel],
            Self::Cancel => &[BoxAnswer::Cancel],
            Self::None => &[],
        }
    }

    fn answer_key(self, key: NamedKey) -> Option<BoxAnswer> {
        match (self, key) {
            (Self::Ok, NamedKey::Enter | NamedKey::Escape) => Some(BoxAnswer::Ok),
            (Self::Cancel, NamedKey::Enter | NamedKey::Escape) => Some(BoxAnswer::Cancel),
            (Self::OkCancel, NamedKey::Enter) => Some(BoxAnswer::Ok),
            (Self::OkCancel, NamedKey::Escape) => Some(BoxAnswer::Cancel),
            (Self::YesNo, NamedKey::Enter) => Some(BoxAnswer::Yes),
            (Self::YesNo, NamedKey::Escape) => Some(BoxAnswer::No),
            _ => None,
        }
    }
}

/// Control paths in the shared message box layout. An empty path leaves the control unbound.
#[derive(Debug, Clone, Copy)]
pub struct BoxControls<'a> {
    pub message: &'a str,
    pub title: &'a str,
    pub entry: &'a str,
    pub ok: &'a str,
    pub yes: &'a str,
    pub no: &'a str,
    pub cancel: &'a str,
}

impl Default for BoxControls<'_> {
    fn default() -> Self {
        Self {
            message: "message",
            title: "title",
            entry: "entry",
            ok: "ok",
            yes: "yes",
            no: "no",
            cancel: "cancel",
        }
    }
}

#[derive(Debug, Default)]
pub struct BoxRequest {
    pub role: String,
    pub text: String,
    pub title: Option<String>,
    pub style: BoxStyle,
    pub prompt: bool,
    pub ignore_keys: bool,
}

#[derive(Debug)]
pub struct MessageBox {
    pub tree: UiTree,
    request: BoxRequest,
    entry: Option<NodeId>,
    prompt_limit: usize,
    answers: Vec<(BoxAnswer, NodeId)>,
    held_cursor: bool,
    placement: BoxPlacement,
    /// UIS-050A (Q-2529): the box's entry took the text focus since the runtime last asked, by a post, a
    /// prompt or a click on it, so any other focused entry, a chat or command entry included, gives it up
    /// ([`MessageBoxes::take_entry_focus`]).
    took_entry: bool,
}

impl MessageBox {
    #[must_use]
    pub fn request(&self) -> &BoxRequest {
        &self.request
    }

    #[must_use]
    pub fn placement(&self) -> BoxPlacement {
        self.placement
    }

    fn configure(&mut self, controls: BoxControls<'_>) {
        let find = |path: &str| {
            (!path.is_empty())
                .then(|| self.tree.find(path.split('/')))
                .flatten()
        };
        self.prompt_limit = 32;
        let message = find(controls.message);
        let title = find(controls.title);
        self.entry = find(controls.entry).filter(|&id| {
            self.tree
                .node(id)
                .is_some_and(|node| matches!(node.kind, NodeKind::Entry(_)))
        });
        let answers = [
            (BoxAnswer::Ok, find(controls.ok)),
            (BoxAnswer::Yes, find(controls.yes)),
            (BoxAnswer::No, find(controls.no)),
            (BoxAnswer::Cancel, find(controls.cancel)),
        ];
        if let Some(node) = message.and_then(|id| self.tree.node_mut(id))
            && matches!(node.kind, NodeKind::Text(_))
        {
            node.text = Some(self.request.text.clone());
            node.hidden = false;
        }
        if let Some(node) = title.and_then(|id| self.tree.node_mut(id))
            && matches!(node.kind, NodeKind::Text(_))
        {
            node.text = Some(self.request.title.clone().unwrap_or_default());
            node.hidden = node.text.as_deref() == Some("");
        }
        let authored_entry = self.placement != BoxPlacement::Screen && !self.request.prompt;
        if let Some(node) = self
            .entry
            .filter(|_| !authored_entry)
            .and_then(|id| self.tree.node_mut(id))
        {
            node.hidden = !self.request.prompt;
            if let NodeKind::Entry(entry) = &mut node.kind {
                entry.multi_line = false;
                entry.text.single_line = true;
                entry.max_bytes = 32;
            }
            node.control = crate::controls::initial_state(&node.kind);
            node.text = Some(String::new());
        }
        self.focus_own_entry(self.entry.filter(|_| self.request.prompt));
        self.answers.clear();
        for (answer, id) in answers {
            if let Some(id) = id.filter(|&id| {
                self.tree
                    .node(id)
                    .is_some_and(|node| matches!(node.kind, NodeKind::Button { .. }))
            }) {
                let enabled = self.request.style.answers().contains(&answer);
                self.tree.set_hidden(id, !enabled);
                if let Some(node) = self.tree.node_mut(id) {
                    node.button_visual = ButtonVisual::Normal;
                    node.control = crate::controls::initial_state(&node.kind);
                }
                if enabled {
                    self.answers.push((answer, id));
                }
            }
        }
    }

    #[must_use]
    pub fn has_answer(&self, answer: BoxAnswer) -> bool {
        self.answers.iter().any(|&(choice, id)| {
            choice == answer
                && self.tree.is_visible(id)
                && self.tree.node(id).is_some_and(|node| !node.disabled)
        })
    }

    pub fn prompt_text(&self) -> Option<&str> {
        self.request.prompt.then(|| {
            self.entry
                .and_then(|id| self.tree.node(id)?.text.as_deref())
                .unwrap_or_default()
        })
    }

    /// Enables an entry with the byte limit of this prompt, if it has a bound editor.
    pub fn configure_prompt(&mut self, max_bytes: u16) -> bool {
        let Some(node) = self.entry.and_then(|id| self.tree.node_mut(id)) else {
            return false;
        };
        let NodeKind::Entry(entry) = &mut node.kind else {
            return false;
        };
        self.request.prompt = true;
        self.prompt_limit = max_bytes as usize;
        entry.max_bytes = max_bytes;
        node.hidden = false;
        self.focus_own_entry(self.entry);
        true
    }

    /// Focuses `entry` in the box's tree. An entry that newly has the focus takes the keyboard (UIS-051, UIS-050A).
    fn focus_own_entry(&mut self, entry: Option<NodeId>) {
        let before = self.tree.focused_entry();
        self.tree.focus_entry(entry);
        let after = self.tree.focused_entry();
        self.took_entry |= after.is_some() && after != before;
    }

    /// Updates the committed value of a single-line prompt (UIS-051).
    pub fn set_prompt_text(&mut self, text: &str) {
        if !self.request.prompt {
            return;
        }
        if let Some(entry) = self.entry.and_then(|id| self.tree.node_mut(id)) {
            entry.text = Some(prompt_prefix(text, self.prompt_limit));
        }
    }

    fn key(
        &mut self,
        event: &KeyboardEvent,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        if behaviour.key(&mut self.tree, event, platform, events) {
            return true;
        }
        // A minimal prompt is usable in a headless host. Full entry controls can handle editing
        // and composition in the behaviour hook.
        if !self.request.prompt || self.tree.focused_entry().is_none() {
            return false;
        }
        match event {
            KeyboardEvent::Text(TextEvent::Chars(text) | TextEvent::CompositionCommit(text)) => {
                let mut value = self.prompt_text().unwrap_or_default().to_owned();
                value.push_str(text);
                self.set_prompt_text(&value);
                true
            }
            KeyboardEvent::Key(key)
                if key.state == ButtonState::Pressed
                    && key.logical == LogicalKey::Named(NamedKey::Backspace) =>
            {
                let value = self.prompt_text().unwrap_or_default().to_owned();
                if let Some((index, _)) = value.grapheme_indices(true).next_back()
                    && let Some(prefix) = value.get(..index)
                {
                    self.set_prompt_text(prefix);
                }
                true
            }
            _ => false,
        }
    }

    /// The shown answer button held down, if any.
    fn pressed(&self) -> Option<NodeId> {
        self.answers.iter().map(|&(_, id)| id).find(|&id| {
            self.tree.node(id).is_some_and(
                |node| matches!(&node.control, ControlState::Button(button) if button.held.is_some()),
            )
        })
    }

    fn clear_press(&mut self) {
        for (_, id) in self.answers.clone() {
            crate::controls::cancel_capture(&mut self.tree, id);
        }
    }

    /// One mouse pass over an answer button, a push button of the box layout (UIS-030, UIS-051): its hover and
    /// pressed images, its `hover` and `click` sounds and the edge-triggered leave. A release over the button
    /// answers with it; the button's own `down`, `repeat` and `click` events stay inside the box.
    fn mouse_answer(
        &mut self,
        id: NodeId,
        (input, previous_cursor): (&UiInput, Option<CursorPosition>),
        (dt, repeat_delay): (f64, f64),
        events: &mut Vec<UiEvent>,
    ) -> (bool, Option<BoxAnswer>) {
        let Some(node) = self.tree.node_mut(id) else {
            return (false, None);
        };
        if node.disabled {
            crate::controls::rest_disabled_button(&mut self.tree, id);
            return (false, None);
        }
        let over = input.cursor.is_some_and(|point| node.hit_test(point));
        let pass = ButtonPass {
            input,
            previous_cursor,
            rule: HoverRule::Edge,
            dt,
            repeat_delay,
        };
        let from = events.len();
        let used = crate::controls::push_button(node, id, pass, events);
        let mut clicked = false;
        let mut index = from;
        while let Some(event) = events.get(index) {
            match *event {
                UiEvent::Click { node } if node == id => {
                    clicked = true;
                    events.remove(index);
                }
                UiEvent::Down { node } | UiEvent::Repeat { node } | UiEvent::Toggled { node, .. }
                    if node == id =>
                {
                    events.remove(index);
                }
                _ => index += 1,
            }
        }
        let answer = (clicked && over)
            .then(|| {
                self.answers
                    .iter()
                    .find(|(_, node)| *node == id)
                    .map(|(answer, _)| *answer)
            })
            .flatten();
        (used, answer)
    }

    fn mouse(
        &mut self,
        input: &UiInput,
        previous_cursor: Option<CursorPosition>,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> (bool, Option<BoxAnswer>) {
        let entry_press = input.left.press
            && self.entry.is_some_and(|id| {
                self.tree.is_visible(id)
                    && self
                        .tree
                        .node(id)
                        .is_some_and(|node| input.cursor.is_some_and(|point| node.hit_test(point)))
            });
        let result = self.mouse_pass(input, previous_cursor, behaviour, events);
        // UIS-050A (Q-2529): a click back on the box's entry gives it the keys again from an entry focused since
        // the box was posted. Q-2532: that entry may have given up the focus to it (UIS-034: a click in an entry
        // focuses it).
        if entry_press && self.entry.is_some() {
            self.tree.focus_entry(self.entry);
            self.took_entry |= self.tree.focused_entry() == self.entry;
        }
        result
    }

    fn mouse_pass(
        &mut self,
        input: &UiInput,
        previous_cursor: Option<CursorPosition>,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> (bool, Option<BoxAnswer>) {
        let hit = |tree: &UiTree, node| {
            tree.is_visible(node)
                && tree
                    .node(node)
                    .is_some_and(|node| input.cursor.is_some_and(|point| node.hit_test(point)))
        };
        // A held answer button keeps the mouse until its release, which answers only inside it (UIS-030, Q-2502).
        let timing = behaviour.button_timing();
        if let Some(pressed) = self.pressed() {
            let (_, answer) = self.mouse_answer(pressed, (input, previous_cursor), timing, events);
            return (true, answer);
        }
        for id in self.tree.child_ids_front_to_back() {
            if !self.tree.is_visible(id) {
                continue;
            }
            if self.answers.iter().any(|(_, node)| *node == id) {
                let (used, answer) = self.mouse_answer(id, (input, previous_cursor), timing, events);
                if used {
                    return (true, answer);
                }
            } else {
                if behaviour.mouse(&mut self.tree, id, input, events) {
                    return (true, None);
                }
                if Some(id) == self.entry && input.left.press && hit(&self.tree, id) {
                    self.tree.focus_entry(Some(id));
                    return (true, None);
                }
            }
        }
        (false, None)
    }
}

fn prompt_prefix(text: &str, limit: usize) -> String {
    let mut prefix = String::new();
    for grapheme in text.graphemes(true) {
        if grapheme.contains(['\r', '\n', '\t']) || prefix.len() + grapheme.len() > limit {
            break;
        }
        prefix.push_str(grapheme);
    }
    prefix
}

/// Visible boxes in posting order, with the most recently posted last (UIS-051).
#[derive(Debug, Default)]
pub struct MessageBoxes {
    boxes: Vec<MessageBox>,
    pub modal: bool,
    /// The cursor of the previous frame's pass, for the answer buttons' leave (UIS-030).
    previous_cursor: Option<CursorPosition>,
}

impl MessageBoxes {
    pub fn visible(&self) -> impl DoubleEndedIterator<Item = &MessageBox> {
        self.boxes.iter()
    }

    #[must_use]
    pub fn focused(&self) -> Option<&MessageBox> {
        self.boxes.last()
    }

    pub fn focused_mut(&mut self) -> Option<&mut MessageBox> {
        self.boxes.last_mut()
    }

    pub fn post(
        &mut self,
        windows: &WindowManager,
        nation: u32,
        request: BoxRequest,
        controls: BoxControls<'_>,
    ) {
        self.post_placed(windows, nation, request, controls, BoxPlacement::Screen);
    }

    /// [`Self::post`] at `placement`. Reusing a box for a window's own box, or a window's own box for a shared one,
    /// rebuilds its tree from `nation`'s layout, since the two may come from different nations' layouts (IWN-088).
    pub fn post_placed(
        &mut self,
        windows: &WindowManager,
        nation: u32,
        request: BoxRequest,
        controls: BoxControls<'_>,
        placement: BoxPlacement,
    ) {
        let mut message = match self
            .boxes
            .iter()
            .position(|message| message.request.text == request.text)
        {
            Some(index) => {
                let mut message = self.boxes.remove(index);
                message.request = request;
                if placement != BoxPlacement::Screen || message.placement != BoxPlacement::Screen {
                    message.tree = windows.message_tree(nation);
                    message.held_cursor = false;
                }
                message.placement = placement;
                message
            }
            None => MessageBox {
                tree: windows.message_tree(nation),
                request,
                entry: None,
                prompt_limit: 32,
                answers: Vec::new(),
                held_cursor: false,
                placement,
                took_entry: false,
            },
        };
        windows.place_message(&mut message.tree, message.placement);
        message.configure(controls);
        self.boxes.push(message);
    }

    pub fn hide(&mut self, text: &str) -> bool {
        let Some(index) = self.boxes.iter().position(|message| message.request.text == text) else {
            return false;
        };
        self.boxes.remove(index);
        true
    }

    pub fn clear(&mut self) {
        self.boxes.clear();
    }

    /// UIS-050A (Q-2529): whether a visible box's entry took the text focus since the last call (posted with
    /// its entry focused, given a prompt, or clicked); the call clears that mark on every box.
    pub(crate) fn take_entry_focus(&mut self) -> bool {
        let mut took = false;
        for message in &mut self.boxes {
            took |= std::mem::take(&mut message.took_entry);
        }
        took
    }

    /// UIS-050A (Q-2532): a window's entry took the text focus, so every box's entry gives it up until a click on it.
    pub(crate) fn yield_entries(&mut self) {
        for message in &mut self.boxes {
            message.tree.focus_entry(None);
        }
    }

    pub(crate) fn reflow(&mut self, windows: &WindowManager) {
        for message in &mut self.boxes {
            windows.place_message(&mut message.tree, message.placement);
        }
    }

    /// IWN-088 (Q-2021): keeps each window's own box centred on its window as the window moves.
    pub(crate) fn follow(&mut self, windows: &WindowManager) {
        for message in &mut self.boxes {
            if let BoxPlacement::Window(window) = message.placement {
                windows.follow_message(&mut message.tree, window);
            }
        }
    }

    fn answer(&mut self, index: usize, answer: BoxAnswer, events: &mut Vec<UiEvent>) {
        let message = self.boxes.remove(index);
        events.push(UiEvent::BoxAnswered {
            text: message
                .prompt_text()
                .map(|text| prompt_prefix(text, message.prompt_limit)),
            role: message.request.role,
            answer,
        });
    }

    pub(crate) fn key(
        &mut self,
        event: &KeyboardEvent,
        platform: &mut dyn UiPlatform,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(message) = self.boxes.last_mut() else {
            return false;
        };
        if let KeyboardEvent::Key(key) = event
            && key.state == ButtonState::Pressed
            && let LogicalKey::Named(name) = key.logical
            && matches!(name, NamedKey::Enter | NamedKey::Escape)
        {
            if message.request.ignore_keys {
                return false;
            }
            if let Some(answer) = message.request.style.answer_key(name) {
                if !key.repeat {
                    self.answer(self.boxes.len() - 1, answer, events);
                }
                return true;
            }
        }
        message.key(event, platform, behaviour, events)
    }

    pub(crate) fn wheel(
        &mut self,
        wheel: [f32; 2],
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(message) = self.boxes.last_mut() else {
            return false;
        };
        behaviour.wheel(&mut message.tree, wheel, events);
        true
    }

    pub(crate) fn mouse(
        &mut self,
        input: &UiInput,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let held: Vec<_> = self
            .boxes
            .iter_mut()
            .map(|message| {
                let current = input.cursor.is_some_and(|point| message.tree.hit_root(point));
                std::mem::replace(&mut message.held_cursor, current) || current
            })
            .collect();
        let previous_cursor = std::mem::replace(&mut self.previous_cursor, input.cursor);
        let used = self
            .boxes
            .iter_mut()
            .zip(held)
            .enumerate()
            .rev()
            .find_map(|(index, (message, held))| {
                let (used, answer) = message.mouse(input, previous_cursor, behaviour, events);
                (used || held).then_some((index, answer))
            });
        if let Some((index, answer)) = used {
            if !input.left.held {
                for message in self.boxes.iter_mut().take(index) {
                    message.clear_press();
                }
            }
            if let Some(answer) = answer {
                self.answer(index, answer, events);
            }
            return true;
        }
        self.modal && !self.boxes.is_empty() && input.has_button_activity()
    }

    pub(crate) fn tick(&mut self, dt: f64, behaviour: &mut impl UiBehaviour, events: &mut Vec<UiEvent>) {
        for message in &mut self.boxes {
            behaviour.tick(&mut message.tree, dt, events);
        }
    }
}
