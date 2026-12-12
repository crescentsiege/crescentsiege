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
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey, TextEvent, UiInput},
    tree::{ButtonVisual, NodeId, UiTree},
    windows::WindowManager,
};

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
    pressed: Option<NodeId>,
    held_cursor: bool,
}

impl MessageBox {
    #[must_use]
    pub fn request(&self) -> &BoxRequest {
        &self.request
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
        if let Some(node) = self.entry.and_then(|id| self.tree.node_mut(id)) {
            node.hidden = !self.request.prompt;
            if let NodeKind::Entry(entry) = &mut node.kind {
                entry.multi_line = false;
                entry.text.single_line = true;
                entry.max_bytes = 32;
            }
            node.control = crate::controls::initial_state(&node.kind);
            node.text = Some(String::new());
        }
        self.tree.focus_entry(self.entry.filter(|_| self.request.prompt));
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
                }
                if enabled {
                    self.answers.push((answer, id));
                }
            }
        }
        self.pressed = None;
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
        self.tree.focus_entry(self.entry);
        true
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

    fn clear_press(&mut self) {
        if let Some(node) = self.pressed.take().and_then(|id| self.tree.node_mut(id)) {
            node.button_visual = ButtonVisual::Normal;
        }
    }

    fn mouse(
        &mut self,
        input: &UiInput,
        behaviour: &mut impl UiBehaviour,
        events: &mut Vec<UiEvent>,
    ) -> (bool, Option<BoxAnswer>) {
        let hit = |tree: &UiTree, node| {
            tree.is_visible(node)
                && tree
                    .node(node)
                    .is_some_and(|node| input.cursor.is_some_and(|point| node.hit_test(point)))
        };
        if input.left.release
            && let Some(pressed) = self.pressed.take()
        {
            let over = hit(&self.tree, pressed);
            if let Some(node) = self.tree.node_mut(pressed) {
                node.button_visual = if over {
                    ButtonVisual::Hover
                } else {
                    ButtonVisual::Normal
                };
            }
            let answer = over
                .then(|| {
                    self.answers
                        .iter()
                        .find(|(_, id)| *id == pressed)
                        .map(|(answer, _)| *answer)
                })
                .flatten();
            return (true, answer);
        }
        if self.pressed.is_some() && input.left.held {
            return (true, None);
        }
        for id in self.tree.child_ids_front_to_back() {
            if self.answers.iter().any(|(_, node)| *node == id) {
                if input.left.press && hit(&self.tree, id) {
                    self.pressed = Some(id);
                    if let Some(node) = self.tree.node_mut(id) {
                        node.button_visual = ButtonVisual::Pressed;
                        if let Some(asset) = &node.sounds.click {
                            events.push(UiEvent::PlaySound { asset: asset.clone() });
                        }
                    }
                    return (true, None);
                }
            } else if self.tree.is_visible(id) {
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
        let mut message = match self
            .boxes
            .iter()
            .position(|message| message.request.text == request.text)
        {
            Some(index) => {
                let mut message = self.boxes.remove(index);
                message.request = request;
                windows.centre_message(&mut message.tree);
                message
            }
            None => MessageBox {
                tree: windows.message_tree(nation),
                request,
                entry: None,
                prompt_limit: 32,
                answers: Vec::new(),
                pressed: None,
                held_cursor: false,
            },
        };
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

    pub(crate) fn reflow(&mut self, windows: &WindowManager) {
        for message in &mut self.boxes {
            windows.centre_message(&mut message.tree);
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
        let used = self
            .boxes
            .iter_mut()
            .zip(held)
            .enumerate()
            .rev()
            .find_map(|(index, (message, held))| {
                let (used, answer) = message.mouse(input, behaviour, events);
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
