//! Text entry (UIS-034, UIS-061, STR-030).

use std::ops::Range;

use cs_formats::layout::{Entry as Spec, HorizontalAlign, NodeKind, Rect, Text, TextValue, VerticalAlign};
use icu_normalizer::ComposingNormalizer;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::{
    ImePurpose, NodeId, UiEvent, UiPlatform,
    draw::{UiFilter, UiQuad, UiTexture},
    input::{
        ButtonState, CursorPosition, KeyboardEvent, LogicalKey, Modifiers, NamedKey, TextEvent, UiInput,
    },
    text::{MAX_TEXT_BYTES, TextDraw, TextError, TextFrame, TextMeasurement, TextMetrics},
    tree::UiTree,
};

use super::{ControlSettings, ControlState, clip_quad};

/// Per-entry editing state. The committed value is stored in `UiNode::text`.
#[derive(Debug, Default)]
pub struct Entry {
    caret: Option<usize>,
    anchor: Option<usize>,
    scroll: [f32; 2],
    pub(super) dragging: bool,
    max_graphemes: Option<usize>,
    /// Substitution for pasted or committed line breaks in a single-line field.
    pub newline: Option<String>,
    /// Label displayed in an empty, unfocused field.
    pub placeholder: Option<String>,
}

impl Entry {
    /// Select the current value when opening an authored entry as a dialog.
    pub fn select_all(&mut self, value: &str) {
        self.caret = Some(value.len());
        self.anchor = Some(0);
    }

    /// Apply the field's STR-030 grapheme limit in addition to its authored byte limit.
    pub fn set_max_graphemes(&mut self, limit: Option<usize>) {
        self.max_graphemes = limit;
    }

    fn caret(&self, value: &str) -> usize {
        boundary(value, self.caret.unwrap_or(value.len()))
    }

    fn selection(&self, value: &str) -> Range<usize> {
        let caret = self.caret(value);
        let anchor = self.anchor.map_or(caret, |i| boundary(value, i));
        caret.min(anchor)..caret.max(anchor)
    }

    fn move_to(&mut self, value: &str, target: usize, extend: bool) {
        self.anchor = extend.then(|| self.anchor.unwrap_or(self.caret(value)));
        self.caret = Some(target);
    }

    fn insert(&mut self, spec: &Spec, value: &str, range: Range<usize>, input: &str) -> Option<String> {
        let mut filtered = String::new();
        for ch in input.chars() {
            if ch == '\n'
                && let Some(newline) = &self.newline
            {
                filtered.push_str(newline);
                continue;
            }
            if if spec.digits {
                ch.is_ascii_digit()
            } else {
                !ch.is_control() || (spec.multi_line && ch == '\n')
            } {
                filtered.push(ch);
            }
        }
        if filtered.is_empty() {
            return None;
        }

        let before = value.get(..range.start)?;
        let after = value.get(range.end..)?;
        let nfc = ComposingNormalizer::new_nfc();
        let input = nfc.normalize(&filtered);
        let mut ends: Vec<_> = input.grapheme_indices(true).map(|(i, _)| i).collect();
        ends.push(input.len());
        let candidate = |end| {
            let prefix = nfc
                .normalize(&format!("{before}{}", input.get(..end).unwrap_or_default()))
                .into_owned();
            let caret = prefix.len();
            let text = nfc.normalize(&format!("{prefix}{after}")).into_owned();
            (text, caret)
        };
        let fits = |text: &str| {
            text.len() <= usize::from(spec.max_bytes)
                && self
                    .max_graphemes
                    .is_none_or(|limit| text.graphemes(true).take(limit.saturating_add(1)).count() <= limit)
        };
        let count = ends.partition_point(|&end| fits(&candidate(end).0));
        let end = *ends.get(count.checked_sub(1)?)?;
        if end == 0 {
            return None;
        }
        let (text, caret) = candidate(end);
        self.caret = Some(
            text.grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
                .find(|&i| i >= caret)
                .unwrap_or(text.len()),
        );
        self.anchor = None;
        Some(text)
    }
}

#[derive(Debug, Default)]
pub(super) struct Focus {
    node: Option<NodeId>,
    enabled: bool,
    purpose: ImePurpose,
    composition: Option<Composition>,
    discard_commit: bool,
    replace: bool,
    blink: f64,
    cursor_area: Option<Rect>,
    system_window: bool,
    modifiers: Modifiers,
}

#[derive(Debug, Default)]
struct Composition {
    text: String,
    cursor: Option<(usize, usize)>,
}

impl Focus {
    pub(super) fn advance(&mut self, dt: f64, settings: ControlSettings) {
        self.blink = (self.blink + dt) % (2.0 * period(settings));
    }

    pub(super) fn sync(
        &mut self,
        tree: Option<&mut UiTree>,
        platform: &mut dyn UiPlatform,
        metrics: &mut impl TextMetrics,
        settings: ControlSettings,
    ) {
        let target = tree.filter(|_| platform.window_focused()).and_then(|tree| {
            let id = tree.focused_entry()?;
            Some((tree, id))
        });
        let spec = target
            .as_ref()
            .and_then(|(tree, id)| match &tree.node(*id)?.kind {
                NodeKind::Entry(spec) => Some(spec),
                _ => None,
            });
        let node = target.as_ref().map(|(_, id)| *id);
        let enabled = spec.is_some_and(|spec| !spec.password && !spec.digits);
        let purpose = if spec.is_some_and(|spec| spec.password) {
            ImePurpose::Password
        } else {
            ImePurpose::Normal
        };

        if self.node != node || self.enabled != enabled || self.purpose != purpose {
            let interrupted = self.composition.take().is_some();
            if self.enabled && (!enabled || interrupted) {
                platform.set_ime_allowed(false);
            }
            self.discard_commit |= interrupted;
            self.replace = spec.is_some_and(|spec| spec.replace_on_first_key);
            self.blink = 0.0;
            self.cursor_area = None;
            self.node = node;
            if self.purpose != purpose {
                platform.set_ime_purpose(purpose);
            }
            self.purpose = purpose;
            if enabled && (!self.enabled || interrupted) {
                platform.set_ime_allowed(true);
            }
            self.enabled = enabled;
        }
        self.system_window = platform.has_system_composition_window();
        let Some((tree, id)) = target else { return };
        let Some((spec, state, current)) = editor(tree, id) else {
            return;
        };
        let viewport = Viewport::for_entry(tree, id, spec);
        let display = Display::new(spec, current, state, self.inline(settings));
        let layout = viewport.layout(&display, metrics);
        let offset = display.caret.unwrap_or(display.insertion);
        let caret = layout.caret(offset, state.scroll);
        let scroll = viewport.follow(caret, state.scroll, layout.height);
        let area = clipped_caret(layout.caret(offset, scroll), layout.height, viewport.rect);
        if let Some(ControlState::Entry(state)) = tree.node_mut(id).map(|node| &mut node.control) {
            state.scroll = scroll;
        }
        if enabled && self.cursor_area != Some(area) {
            platform.set_ime_cursor_area(area);
            self.cursor_area = Some(area);
        }
    }

    fn inline(&self, settings: ControlSettings) -> Option<&Composition> {
        (settings.ime_inline || !self.system_window)
            .then_some(self.composition.as_ref())
            .flatten()
    }

    pub(super) fn key(
        &mut self,
        tree: &mut UiTree,
        event: &KeyboardEvent,
        platform: &mut dyn UiPlatform,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        if let KeyboardEvent::Modifiers(modifiers) = event {
            self.modifiers = *modifiers;
            return false;
        }
        let Some(id) = tree.focused_entry().filter(|&id| self.node == Some(id)) else {
            return false;
        };
        let Some(node) = tree.node_mut(id) else {
            return false;
        };
        let (NodeKind::Entry(spec), ControlState::Entry(state)) = (&node.kind, &mut node.control) else {
            return false;
        };
        let original = value(node.text.as_deref(), spec);
        let mut value = original.to_owned();

        match event {
            KeyboardEvent::Text(text) => {
                let input = match text {
                    TextEvent::Chars(input) if self.composition.is_none() && !shortcut(self.modifiers) => {
                        self.discard_commit = false;
                        input
                    }
                    TextEvent::CompositionStart if self.enabled => {
                        self.discard_commit = false;
                        self.composition = Some(Composition::default());
                        self.blink = 0.0;
                        return true;
                    }
                    TextEvent::CompositionUpdate { text, cursor } if self.enabled && !self.discard_commit => {
                        self.composition = Some(Composition {
                            text: text.clone(),
                            cursor: *cursor,
                        });
                        self.blink = 0.0;
                        return true;
                    }
                    TextEvent::CompositionCommit(input) if self.enabled => {
                        self.composition = None;
                        if std::mem::take(&mut self.discard_commit) {
                            return true;
                        }
                        input
                    }
                    TextEvent::CompositionCancel => {
                        self.composition = None;
                        self.blink = 0.0;
                        return true;
                    }
                    _ => return true,
                };
                self.clear_on_first_key(state, &mut value);
                let range = state.selection(&value);
                if let Some(text) = state.insert(spec, &value, range, input) {
                    value = text;
                }
            }
            KeyboardEvent::Key(key) if key.state == ButtonState::Pressed && !key.synthetic => {
                if self.composition.is_some() {
                    if key.logical == LogicalKey::Named(NamedKey::Escape) {
                        self.cancel(platform);
                    }
                    return true;
                }
                if matches!(key.logical, LogicalKey::Named(NamedKey::Escape)) {
                    return false;
                }
                if matches!(key.logical, LogicalKey::Named(NamedKey::Tab)) {
                    return true;
                }
                let command = command(&key.logical, self.modifiers);
                if spec.password && matches!(command, Some(Command::Copy | Command::Cut)) {
                    return true;
                }
                match (command, &key.logical) {
                    (Some(command), _) => {
                        self.clear_on_first_key(state, &mut value);
                        edit_command(command, state, spec, &mut value, platform);
                    }
                    (None, LogicalKey::Named(NamedKey::Enter)) => {
                        self.clear_on_first_key(state, &mut value);
                        if spec.multi_line {
                            let range = state.selection(&value);
                            if let Some(text) = state.insert(spec, &value, range, "\n") {
                                value = text;
                            }
                        } else {
                            events.push(UiEvent::Submit { node: id });
                        }
                    }
                    (
                        None,
                        LogicalKey::Named(
                            NamedKey::Backspace
                            | NamedKey::Delete
                            | NamedKey::ArrowLeft
                            | NamedKey::ArrowRight
                            | NamedKey::Home
                            | NamedKey::End,
                        ),
                    ) => {
                        self.clear_on_first_key(state, &mut value);
                        if let LogicalKey::Named(key) = key.logical {
                            edit_key(key, state, &mut value, self.modifiers.shift);
                        }
                    }
                    (None, LogicalKey::Character(_) | LogicalKey::Named(NamedKey::Space)) => return true,
                    _ => return false,
                }
            }
            _ => return false,
        }
        self.blink = 0.0;
        if value != original {
            node.text = Some(value);
            events.push(UiEvent::TextChanged { node: id });
        }
        true
    }

    fn clear_on_first_key(&mut self, state: &mut Entry, value: &mut String) {
        if std::mem::take(&mut self.replace) {
            value.clear();
            state.move_to(value, 0, false);
        }
    }

    fn cancel(&mut self, platform: &mut dyn UiPlatform) {
        self.discard_commit |= self.composition.take().is_some();
        self.blink = 0.0;
        if self.enabled {
            platform.set_ime_allowed(false);
            platform.set_ime_allowed(true);
        }
    }

    pub(super) fn mouse(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        input: &UiInput,
        over: bool,
        metrics: &mut impl TextMetrics,
    ) -> (bool, bool) {
        let Some((spec, state, committed)) = editor(tree, id) else {
            return (false, false);
        };
        let press = over && input.left.press;
        if !press && !state.dragging {
            return (false, false);
        }
        let position = input.cursor.map(|point| {
            let display = Display::new(spec, committed, state, None);
            let viewport = Viewport::for_entry(tree, id, spec);
            let layout = viewport.layout(&display, metrics);
            display.committed_offset(layout.hit(point, state.scroll))
        });
        let Some(node) = tree.node_mut(id) else {
            return (false, false);
        };
        let (NodeKind::Entry(spec), ControlState::Entry(state)) = (&node.kind, &mut node.control) else {
            return (false, false);
        };
        state.dragging = input.left.held;
        if let Some(offset) = position {
            let value = value(node.text.as_deref(), spec);
            state.move_to(value, boundary(value, offset), !press || input.modifiers.shift);
        }
        if self.node == Some(id) {
            self.blink = 0.0;
        }
        if press {
            tree.focus_entry(Some(id));
        }
        (true, input.left.held)
    }
}

fn editor(tree: &UiTree, id: NodeId) -> Option<(&Spec, &Entry, &str)> {
    let node = tree.node(id)?;
    let (NodeKind::Entry(spec), ControlState::Entry(state)) = (&node.kind, &node.control) else {
        return None;
    };
    Some((spec, state, value(node.text.as_deref(), spec)))
}

/// LAY-002 allows a text child to supply an entry's visual style and inset.
pub(crate) fn text_child(tree: &UiTree, id: NodeId) -> Option<NodeId> {
    tree.node(id)?.children().iter().rev().copied().find(|&child| {
        tree.node(child)
            .is_some_and(|node| !node.hidden && matches!(node.kind, NodeKind::Text(_)))
    })
}

fn period(settings: ControlSettings) -> f64 {
    if settings.caret_period > 0.0 && settings.caret_period <= f64::MAX / 2.0 {
        settings.caret_period
    } else {
        0.4
    }
}

fn value<'a>(value: Option<&'a str>, spec: &'a Spec) -> &'a str {
    value
        .or(match &spec.text.text {
            Some(TextValue::Literal(text)) => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or_default()
}

fn boundary(text: &str, offset: usize) -> usize {
    if offset >= text.len() {
        return text.len();
    }
    text.grapheme_indices(true)
        .take_while(|(i, _)| *i <= offset)
        .last()
        .map_or(0, |(i, _)| i)
}

fn shortcut(mods: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        mods.logo
    } else {
        mods.control && !mods.alt
    }
}

#[derive(Clone, Copy)]
enum Command {
    Copy,
    Cut,
    Paste,
    SelectAll,
}

fn command(key: &LogicalKey, mods: Modifiers) -> Option<Command> {
    match key {
        LogicalKey::Named(NamedKey::Copy) => Some(Command::Copy),
        LogicalKey::Named(NamedKey::Cut) => Some(Command::Cut),
        LogicalKey::Named(NamedKey::Paste) => Some(Command::Paste),
        LogicalKey::Character(key) if shortcut(mods) => match key.to_ascii_lowercase().as_str() {
            "c" => Some(Command::Copy),
            "x" => Some(Command::Cut),
            "v" => Some(Command::Paste),
            "a" => Some(Command::SelectAll),
            _ => None,
        },
        _ => None,
    }
}

fn edit_command(
    command: Command,
    state: &mut Entry,
    spec: &Spec,
    value: &mut String,
    platform: &mut dyn UiPlatform,
) {
    let range = state.selection(value);
    match command {
        Command::Copy | Command::Cut => {
            if let Some(selected) = value.get(range.clone()).filter(|s| !s.is_empty()) {
                platform.set_clipboard_text(selected);
                if matches!(command, Command::Cut) {
                    remove(state, value, range);
                }
            }
        }
        Command::Paste => {
            if let Some(input) = platform.clipboard_text()
                && let Some(text) = state.insert(
                    spec,
                    value,
                    range,
                    &input.replace("\r\n", "\n").replace('\r', "\n"),
                )
            {
                *value = text;
            }
        }
        Command::SelectAll => {
            state.anchor = Some(0);
            state.caret = Some(value.len());
        }
    }
}

fn remove(state: &mut Entry, value: &mut String, range: Range<usize>) {
    let caret = range.start;
    value.replace_range(range, "");
    let normalized = ComposingNormalizer::new_nfc().normalize(value);
    if let std::borrow::Cow::Owned(text) = normalized {
        *value = text;
    }
    state.move_to(value, boundary(value, caret), false);
}

fn edit_key(key: NamedKey, state: &mut Entry, value: &mut String, extend: bool) {
    let caret = state.caret(value);
    let selected = state.selection(value);
    let left = || {
        value
            .get(..caret)
            .and_then(|prefix| prefix.grapheme_indices(true).next_back())
            .map_or(0, |(i, _)| i)
    };
    let right = || {
        value
            .get(caret..)
            .and_then(|suffix| suffix.graphemes(true).next())
            .map_or(caret, |g| caret + g.len())
    };
    match key {
        NamedKey::Backspace | NamedKey::Delete => {
            let range = if !selected.is_empty() {
                selected
            } else if key == NamedKey::Backspace {
                left()..caret
            } else {
                caret..right()
            };
            remove(state, value, range);
        }
        NamedKey::ArrowLeft => state.move_to(
            value,
            if !extend && !selected.is_empty() {
                selected.start
            } else {
                left()
            },
            extend,
        ),
        NamedKey::ArrowRight => state.move_to(
            value,
            if !extend && !selected.is_empty() {
                selected.end
            } else {
                right()
            },
            extend,
        ),
        NamedKey::Home => {
            let start = value
                .get(..caret)
                .and_then(|text| text.rfind('\n'))
                .map_or(0, |i| i + 1);
            state.move_to(value, start, extend);
        }
        NamedKey::End => {
            let end = value
                .get(caret..)
                .and_then(|text| text.find('\n'))
                .map_or(value.len(), |i| caret + i);
            state.move_to(value, end, extend);
        }
        _ => {}
    }
}

struct Display {
    text: String,
    /// The committed caret's display offset. Also the candidate anchor if the IME hides its caret.
    insertion: usize,
    caret: Option<usize>,
    selection: Range<usize>,
    preedit: Range<usize>,
    preedit_selection: Range<usize>,
    password_offsets: Vec<usize>,
}

impl Display {
    fn new(spec: &Spec, value: &str, state: &Entry, composition: Option<&Composition>) -> Self {
        let mut password_offsets = Vec::new();
        let mut text = if spec.password {
            password_offsets.extend(value.char_indices().map(|(i, _)| i));
            password_offsets.push(value.len());
            value
                .chars()
                .map(|ch| if ch == '\n' && spec.multi_line { ch } else { '*' })
                .collect()
        } else {
            value.to_owned()
        };
        let offset = |byte| {
            if spec.password {
                password_offsets.partition_point(|&i| i < byte)
            } else {
                byte
            }
        };
        let selected = state.selection(value);
        let mut selection = offset(selected.start)..offset(selected.end);
        let mut insertion = offset(state.caret(value));
        let mut caret = Some(insertion);
        let mut preedit = 0..0;
        let mut preedit_selection = 0..0;
        if let Some(composition) = composition.filter(|c| !c.text.is_empty()) {
            insertion = selection.start;
            text.replace_range(selection, &composition.text);
            selection = 0..0;
            preedit = insertion..insertion + composition.text.len();
            let cursor = composition.cursor.filter(|&(a, b)| {
                a <= b && composition.text.is_char_boundary(a) && composition.text.is_char_boundary(b)
            });
            caret = cursor.map(|(_, b)| insertion + b);
            if let Some((a, b)) = cursor {
                preedit_selection = insertion + a..insertion + b;
            }
        }
        Self {
            text,
            insertion,
            caret,
            selection,
            preedit,
            preedit_selection,
            password_offsets,
        }
    }

    fn committed_offset(&self, display_offset: usize) -> usize {
        self.password_offsets
            .get(display_offset)
            .copied()
            .unwrap_or(display_offset)
    }
}

struct Viewport<'a> {
    spec: &'a Spec,
    style: &'a Text,
    rect: Rect,
    clip: [f32; 4],
    scale: f32,
}

struct Layout {
    lines: Vec<Line>,
    height: f32,
    advance: f32,
}

struct Line {
    bytes: Range<usize>,
    measurement: TextMeasurement,
    origin: [f32; 2],
}

impl<'a> Viewport<'a> {
    fn for_entry(tree: &'a UiTree, id: NodeId, spec: &'a Spec) -> Self {
        let rect = tree.node(id).map_or([0; 4], |node| node.rect);
        let child = text_child(tree, id);
        let (style, rect) = child
            .and_then(|child| {
                let node = tree.node(child)?;
                let NodeKind::Text(style) = &node.kind else {
                    return None;
                };
                let [l, t, r, b] = node.rect;
                let [el, et, er, eb] = rect;
                Some((style, [l.max(el), t.max(et), r.min(er), b.min(eb)]))
            })
            .unwrap_or((&spec.text, rect));
        Self {
            spec,
            style,
            rect,
            clip: rect.map(|v| v as f32),
            scale: tree.scale().factor() as f32,
        }
    }

    fn layout(&self, display: &Display, metrics: &mut impl TextMetrics) -> Layout {
        let font = &self.style.font;
        let [left, top, right, bottom] = self.clip;
        let height = metrics.measure(font, self.scale, "").line_height.max(1.0);
        let spacing = (self.style.line_spacing as f32 * self.scale).round();
        let advance = (height + spacing).max(1.0);
        let width = (right - left).max(1.0);
        let measure = |metrics: &mut _, text| TextMetrics::measure(metrics, font, self.scale, text);
        let mut lines = Vec::new();
        let mut offset = 0;
        let mut y = top;
        for paragraph in display.text.split('\n') {
            let mut start = 0;
            let mut x = left;
            loop {
                let remaining = paragraph.get(start..).unwrap_or_default();
                let end = remaining
                    .grapheme_indices(true)
                    .map(|(i, _)| i)
                    .chain([remaining.len()])
                    .take_while(|&i| i <= MAX_TEXT_BYTES)
                    .last()
                    .unwrap_or(0);
                // A pathological cluster longer than the draw limit still advances the editor.
                let end = if end == 0 {
                    remaining.graphemes(true).next().map_or(0, str::len)
                } else {
                    end
                };
                let mut end = start + end;
                let mut measured = measure(metrics, paragraph.get(start..end).unwrap_or_default());
                if self.spec.multi_line && measured.width > width && start < end {
                    let chunk = paragraph.get(start..end).unwrap_or_default();
                    let stops: Vec<_> = chunk.grapheme_indices(true).map(|(i, _)| i).skip(1).collect();
                    let count = stops.partition_point(|&i| {
                        measure(metrics, chunk.get(..i).unwrap_or_default()).width <= width
                    });
                    let limit = count
                        .checked_sub(1)
                        .and_then(|i| stops.get(i))
                        .copied()
                        .unwrap_or_else(|| chunk.graphemes(true).next().map_or(0, str::len));
                    let fitting = chunk.get(..limit).unwrap_or_default();
                    let wrap = fitting.rfind(' ').map_or(limit, |space| space + 1);
                    end = start + wrap;
                    measured = measure(metrics, paragraph.get(start..end).unwrap_or_default());
                }
                let pen_x = if !self.spec.multi_line
                    && start == 0
                    && end == paragraph.len()
                    && measured.width < width
                {
                    let spare = width - measured.width;
                    x + match self.style.align {
                        HorizontalAlign::Left => 0.0,
                        HorizontalAlign::Centre => (spare / 2.0).floor(),
                        HorizontalAlign::Right => spare,
                    }
                } else {
                    x
                };
                let pen_y = if self.spec.multi_line {
                    y
                } else {
                    let spare = (bottom - top - height).max(0.0);
                    top + match self.style.valign {
                        VerticalAlign::Top => 0.0,
                        VerticalAlign::Middle => (spare / 2.0).floor(),
                        VerticalAlign::Bottom => spare,
                    }
                };
                // A single line's draw-limit chunks follow one another; a wrapped line starts at the left edge
                // (UIS-034, #257).
                if !self.spec.multi_line {
                    x += measured.width;
                }
                lines.push(Line {
                    bytes: offset + start..offset + end,
                    measurement: measured,
                    origin: [pen_x, pen_y],
                });
                if self.spec.multi_line {
                    y += advance;
                }
                if end >= paragraph.len() {
                    break;
                }
                start = end;
            }
            if !self.spec.multi_line {
                break;
            }
            offset += paragraph.len() + 1;
        }
        Layout {
            lines,
            height,
            advance,
        }
    }

    fn follow(&self, [x, y]: [f32; 2], [sx, sy]: [f32; 2], height: f32) -> [f32; 2] {
        let [l, t, r, b] = self.clip;
        let dx = x - x.clamp(l, (r - 1.0).max(l));
        let dy = y - y.clamp(t, (b - height).max(t));
        let y = if self.spec.multi_line && self.spec.auto_scroll {
            (sy + dy).max(0.0)
        } else {
            0.0
        };
        // Only a single-line entry scrolls sideways (UIS-034); a multi-line one wraps instead (#257).
        let x = if self.spec.multi_line {
            0.0
        } else {
            (sx + dx).max(0.0)
        };
        [x, y]
    }
}

impl Layout {
    fn caret(&self, index: usize, [sx, sy]: [f32; 2]) -> [f32; 2] {
        let Some(line) = self.lines.iter().rev().find(|line| line.bytes.start <= index) else {
            return [0.0, 0.0];
        };
        let [x, y] = line.origin;
        [x - sx + line.x(index), y - sy]
    }

    fn hit(&self, point: CursorPosition, [sx, sy]: [f32; 2]) -> usize {
        let x = point.x as f32 + sx;
        let y = point.y as f32 + sy;
        let row_distance =
            |line: &Line| (y - y.clamp(line.origin[1], line.origin[1] + self.advance - 1.0)).abs();
        let horizontal = |line: &Line| {
            let [left, _] = line.origin;
            (x - x.clamp(left, left + line.measurement.width.max(0.0))).abs()
        };
        self.lines
            .iter()
            .min_by(|a, b| {
                row_distance(a)
                    .total_cmp(&row_distance(b))
                    .then_with(|| horizontal(a).total_cmp(&horizontal(b)))
            })
            .map_or(0, |line| {
                let x = x - line.origin[0];
                line.bytes.start
                    + line
                        .measurement
                        .carets
                        .iter()
                        .min_by(|a, b| (x - a.x).abs().total_cmp(&(x - b.x).abs()))
                        .map_or(0, |caret| caret.byte_offset)
            })
    }
}

impl Line {
    fn x(&self, offset: usize) -> f32 {
        let offset = offset.clamp(self.bytes.start, self.bytes.end) - self.bytes.start;
        self.measurement
            .carets
            .iter()
            .filter(|c| c.byte_offset <= offset)
            .max_by_key(|c| c.byte_offset)
            .map_or(0.0, |caret| caret.x)
    }

    fn bands(&self, text: &str, range: &Range<usize>) -> Vec<[f32; 2]> {
        if range.is_empty() || range.start >= self.bytes.end || range.end <= self.bytes.start {
            return Vec::new();
        }
        let mut bands: Vec<[f32; 2]> = text
            .grapheme_indices(true)
            .filter_map(|(i, grapheme)| {
                let j = i + grapheme.len();
                let base = self.bytes.start;
                (base + i < range.end && base + j > range.start).then(|| {
                    let end = self.measurement.carets.iter().filter(|c| c.byte_offset == j);
                    let span = self
                        .measurement
                        .carets
                        .iter()
                        .filter(|c| c.byte_offset == i)
                        .flat_map(|a| end.clone().map(move |b| [a.x.min(b.x), a.x.max(b.x)]))
                        .min_by(|[a, b], [c, d]| (b - a).total_cmp(&(d - c)));
                    span.unwrap_or([0.0, 0.0])
                })
            })
            .filter(|[a, b]| a < b)
            .collect();
        bands.sort_by(|[a, _], [b, _]| a.total_cmp(b));
        let mut merged: Vec<[f32; 2]> = Vec::new();
        for [a, b] in bands {
            if let Some(last) = merged.last_mut()
                && let [_, end] = last
                && a <= *end
            {
                *end = end.max(b);
            } else {
                merged.push([a, b]);
            }
        }
        merged
    }
}

fn clipped_caret([x, y]: [f32; 2], height: f32, [l, t, r, b]: Rect) -> Rect {
    let x = (x.round() as i32).clamp(l, r.saturating_sub(1).max(l));
    let top = (y.round() as i32).clamp(t, b.max(t));
    let bottom = ((y + height).round() as i32).clamp(top, b.max(top));
    [x, top, x.saturating_add(1).min(r), bottom]
}

pub(super) fn draw(
    frame: &mut TextFrame<'_>,
    tree: &UiTree,
    id: NodeId,
    focus: &Focus,
    settings: ControlSettings,
) -> Result<(), TextError> {
    let Some((spec, state, value)) = editor(tree, id) else {
        return Ok(());
    };
    let focused = tree.focused_entry() == Some(id) && focus.node == Some(id);
    let composition = if focused { focus.inline(settings) } else { None };
    let value = if tree.focused_entry() != Some(id) && value.is_empty() {
        state.placeholder.as_deref().unwrap_or(value)
    } else {
        value
    };
    let display = Display::new(spec, value, state, composition);
    let viewport = Viewport::for_entry(tree, id, spec);
    let layout = viewport.layout(&display, frame);
    let [sx, sy] = state.scroll;
    let clip = viewport.clip;
    let colour = viewport.style.colour;
    let first = frame.draw_list().quads.len();
    for line in &layout.lines {
        let [x, y] = line.origin;
        let (x, y) = (x - sx, y - sy);
        let [_, top, _, bottom] = clip;
        if y + layout.height <= top || y >= bottom {
            continue;
        }
        let text = display.text.get(line.bytes.clone()).unwrap_or_default();
        let bands = if focused {
            line.bands(text, &display.selection)
        } else {
            Vec::new()
        };
        for &[l, r] in &bands {
            solid(frame, [x + l, y, x + r, y + layout.height], clip, 0xafff_ffff);
        }
        let start = frame.draw_list().quads.len();
        let [shadows, outlines] = frame.draw_control(
            &viewport.style.font,
            viewport.scale,
            text,
            TextDraw {
                origin: [x, y],
                colour,
                drop_shadow: viewport.style.shadow,
                ..TextDraw::default()
            },
        )?;
        if !bands.is_empty() {
            let quads = &mut frame.draw_list().quads;
            let fill = quads.split_off(start + shadows + outlines);
            for quad in fill {
                let [left, t, right, b] = quad.rect;
                let mut pen = left;
                for &[l, r] in &bands {
                    let a = (x + l).clamp(left, right);
                    let z = (x + r).clamp(left, right);
                    append_piece(quads, &quad, [pen, t, a, b], colour);
                    append_piece(quads, &quad, [a, t, z, b], colour & 0xff00_0000);
                    pen = z;
                }
                append_piece(quads, &quad, [pen, t, right, b], colour);
            }
        }
        for (range, thickness) in [(&display.preedit, 1.0), (&display.preedit_selection, 2.0)] {
            for [l, r] in line.bands(text, range) {
                solid(
                    frame,
                    [x + l, y + layout.height - thickness, x + r, y + layout.height],
                    clip,
                    colour,
                );
            }
        }
        if frame.draw_list().quads.len() > start
            && let Some(lines) = &mut frame.text_lines
        {
            lines.push(super::DrawnTextLine {
                bounds: [x, y, x + line.measurement.width, y + layout.height],
                control: clip,
            });
        }
    }
    super::paint::edit_tail(frame, first, |quad| clip_quad(quad, clip));
    let period = period(settings);
    let cycle = 2.0 * period;
    if focused
        && (composition.is_some() || focus.blink.rem_euclid(cycle) < period)
        && let Some(index) = display.caret
    {
        let rect = clipped_caret(layout.caret(index, state.scroll), layout.height, viewport.rect);
        solid(frame, rect.map(|p| p as f32), clip, colour);
    }
    Ok(())
}

fn append_piece(quads: &mut Vec<UiQuad>, quad: &UiQuad, rect: [f32; 4], colour: u32) {
    let mut piece = quad.clone();
    piece.colour = colour;
    if clip_quad(&mut piece, rect) {
        quads.push(piece);
    }
}

fn solid(frame: &mut TextFrame<'_>, rect: [f32; 4], clip: [f32; 4], colour: u32) {
    let mut quad = UiQuad {
        texture: UiTexture::Solid,
        rect,
        uv: [0.0, 0.0, 1.0, 1.0],
        colour,
        filter: UiFilter::Point,
    };
    if clip_quad(&mut quad, clip) {
        frame.draw_list().quads.push(quad);
    }
}
