//! Runtime layout controls (LAY §2, UIS-030 to UIS-040).

pub mod button;
pub mod entry;
pub mod image;
pub mod list;
mod paint;
pub mod progress;
mod residency;
pub mod scrollbar;
pub mod slider;
pub mod static_area;
pub mod text;
pub mod tooltip;
pub mod tree;

use cs_formats::{
    layout::{LayoutNode, NodeKind, Rect, TextValue},
    strings::StringId,
};

use crate::{
    NodeId, UiBehaviour, UiEvent, UiOverlay,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::UiInput,
    message_box::MessageBoxes,
    placement::size,
    text::{TextEngine, TextError, TextMetrics},
    tree::{ButtonVisual, UiNode, UiTree},
    windows::{WindowId, WindowManager},
};

/// Per-instance behaviour state. The authored properties are on the node's `kind`.
#[derive(Debug, Default)]
pub enum ControlState {
    #[default]
    None,
    Button(button::Button),
    Image(image::Image),
    Text(text::TextControl),
    Entry(entry::Entry),
    List(list::List),
    Progress(progress::Progress),
    Slider(slider::Slider),
    Scrollbar(scrollbar::Scrollbar),
    Tree(tree::Tree),
    TreeNode(tree::TreeNode),
}

/// Dispatches an authored node to its initial control state.
pub fn dispatch(node: &LayoutNode) -> ControlState {
    initial_state(&node.kind)
}

pub(crate) fn initial_state(kind: &NodeKind) -> ControlState {
    match kind {
        NodeKind::Window { .. } | NodeKind::Static | NodeKind::Area { .. } | NodeKind::Tooltip => {
            ControlState::None
        }
        NodeKind::Entry(_) => ControlState::Entry(entry::Entry::default()),
        NodeKind::Image { .. } => ControlState::Image(image::Image::default()),
        NodeKind::Button { .. } => ControlState::Button(button::Button::default()),
        NodeKind::Text(_) => ControlState::Text(text::TextControl::default()),
        NodeKind::List { .. } => ControlState::List(list::List::default()),
        NodeKind::Progress { .. } => ControlState::Progress(progress::Progress::default()),
        NodeKind::Slider { .. } => ControlState::Slider(slider::Slider::default()),
        NodeKind::Scrollbar { .. } => ControlState::Scrollbar(scrollbar::Scrollbar::default()),
        NodeKind::Tree => ControlState::Tree(tree::Tree::default()),
        NodeKind::TreeNode => ControlState::TreeNode(tree::TreeNode::default()),
    }
}

/// Control settings from the corresponding `ui.*` profile keys.
#[derive(Debug, Clone, Copy)]
pub struct ControlSettings {
    pub repeat_delay: f64,
    pub blink_period: f64,
    pub caret_period: f64,
    pub ime_inline: bool,
    pub slider_classic_offset: bool,
    pub tooltip_delay: f64,
    pub tooltip_single_line_max: usize,
    pub linger_seconds: f64,
}

impl Default for ControlSettings {
    fn default() -> Self {
        Self {
            repeat_delay: 0.5,
            blink_period: 0.5,
            caret_period: 0.4,
            ime_inline: true,
            slider_classic_offset: false,
            tooltip_delay: 0.3,
            tooltip_single_line_max: 25,
            linger_seconds: 30.0,
        }
    }
}

/// How a pass decides a button's hover.
#[derive(Debug, Clone, Copy)]
pub(crate) enum HoverRule {
    /// UIS-030: the button's own rectangle; the hover ends on the pass that sees the cursor cross out of it.
    Edge,
    /// A tree's row button (UIS-039): over its row as the tree found it, and not hovered on any other frame.
    Level(bool),
}

type StringLookup = dyn FnMut(&StringId) -> Option<String> + Send;

/// A drawn line's pen bounds and control clip before capture margins (TST-012).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawnTextLine {
    pub bounds: [f32; 4],
    pub control: [f32; 4],
}

/// Controls behaviour for `UiRuntime`, also usable to draw a standalone layout.
pub struct Controls {
    pub text: TextEngine,
    pub settings: ControlSettings,
    strings: Box<StringLookup>,
    tooltip_layout: Option<LayoutNode>,
    tooltip: tooltip::Tooltip,
    textures: residency::TextureHolds,
    input: UiInput,
    /// The cursor of the frame before `input`'s, for UIS-030's leave.
    previous_cursor: Option<crate::input::CursorPosition>,
    dt: f64,
    capture: Option<NodeId>,
    entry_focus: entry::Focus,
    /// Tree-row buttons (UIS-039) found under the cursor this frame; the others lose their hover in the tick.
    level_hovered: Vec<NodeId>,
    drawing: bool,
    text_lines: Option<Vec<DrawnTextLine>>,
    /// Each window of the stack and the quads its paint added, when a host records them.
    window_quads: Option<Vec<(WindowId, std::ops::Range<usize>)>>,
}

impl std::fmt::Debug for Controls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Controls")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Controls {
    /// Draw a rested tooltip for a custom-drawn control.
    pub fn draw_pointer_tooltip(
        &mut self,
        windows: &WindowManager,
        list: &mut UiDrawList,
        cursor: crate::input::CursorPosition,
        value: &str,
        colour: Option<u32>,
    ) -> Result<(), TextError> {
        let placement = tooltip::Placement {
            cursor,
            viewport: windows.viewport(),
            scale: windows.scale(),
            single_line_max: self.settings.tooltip_single_line_max,
            colour,
        };
        let layout = tooltip::layout(windows, self.tooltip_layout.as_ref());
        let mut frame = if std::mem::replace(&mut self.drawing, true) {
            self.text.continue_frame(list)
        } else {
            self.text.begin_frame(list)
        };
        frame.text_lines = self.text_lines.as_mut();
        tooltip::draw(&mut frame, layout, value, placement)
    }

    pub fn pointer_tooltip_delay(&self) -> f64 {
        seconds(self.settings.tooltip_delay, 0.3)
    }

    pub fn new(text: TextEngine, settings: ControlSettings) -> Self {
        Self {
            text,
            settings,
            strings: Box::new(|_| None),
            tooltip_layout: None,
            tooltip: tooltip::Tooltip::default(),
            textures: residency::TextureHolds::default(),
            input: UiInput::default(),
            previous_cursor: None,
            dt: 0.0,
            capture: None,
            entry_focus: entry::Focus::default(),
            level_hovered: Vec::new(),
            drawing: false,
            text_lines: None,
            window_quads: None,
        }
    }

    /// Install the string lookup for layout text and tooltips (LAY-002, Q-1564). With strings loaded it gives
    /// STR-004's text, `[the.id]` for an ID that does not resolve; with none loaded at all it gives `None`, and the
    /// control shows nothing. The default lookup has no strings.
    pub fn set_strings(&mut self, lookup: impl FnMut(&StringId) -> Option<String> + Send + 'static) {
        self.strings = Box::new(lookup);
    }

    /// The text the installed lookup gives the string `id`: what a control showing it draws next.
    pub fn string(&mut self, id: &StringId) -> Option<String> {
        (self.strings)(id)
    }

    /// Override the registry's tooltip layout.
    pub fn set_tooltip_layout(&mut self, root: LayoutNode) {
        self.tooltip_layout = Some(root);
    }

    /// Enable the text bounds hook for subsequent draws (TST-012).
    pub fn record_text(&mut self, enabled: bool) {
        self.text_lines = enabled.then(Vec::new);
    }

    #[must_use]
    pub fn drawn_text(&self) -> &[DrawnTextLine] {
        self.text_lines.as_deref().unwrap_or_default()
    }

    /// Enable recording, for subsequent draws, of the quads each window of the stack adds to the draw list.
    pub fn record_windows(&mut self, enabled: bool) {
        self.window_quads = enabled.then(Vec::new);
    }

    /// The last draw's windows, back to front, each with the range of draw-list quads its paint added.
    #[must_use]
    pub fn drawn_windows(&self) -> &[(WindowId, std::ops::Range<usize>)] {
        self.window_quads.as_deref().unwrap_or_default()
    }

    /// Measure host-managed text with the same font raster settings as layout controls.
    pub fn text_metrics(&mut self) -> &mut impl crate::text::TextMetrics {
        &mut self.text
    }

    /// A tree's rows as drawn and hit (UIS-039), from its top row down to the first one below its clip.
    pub fn tree_rows(&mut self, tree: &UiTree, id: NodeId) -> Vec<tree::TreeRow> {
        tree::rows(tree, id, &mut self.text, &mut *self.strings)
            .iter()
            .map(|row| row.placed(tree))
            .collect()
    }

    /// Draw one complete static layout with its current control state.
    pub fn draw_layout(&mut self, tree: &UiTree, list: &mut UiDrawList) -> Result<(), TextError> {
        self.begin_draw();
        self.paint(tree, list)
    }

    /// Append a host information line to the current UI draw and its glyph-atlas updates.
    pub fn draw_information(
        &mut self,
        list: &mut UiDrawList,
        text: &str,
        origin: [f32; 2],
        scale: f32,
    ) -> Result<(), TextError> {
        self.text_frame(list).draw(
            &cs_formats::layout::Font {
                role: "ui".into(),
                size: 12.0,
                bold: false,
                italic: false,
            },
            scale,
            text,
            crate::text::TextDraw {
                origin,
                drop_shadow: true,
                ..Default::default()
            },
        )
    }

    /// Append host text to the current frame, sharing the windows' glyph atlas and pin set.
    pub fn text_frame<'a>(&'a mut self, list: &'a mut UiDrawList) -> crate::text::TextFrame<'a> {
        if std::mem::replace(&mut self.drawing, true) {
            self.text.continue_frame(list)
        } else {
            self.text.begin_frame(list)
        }
    }

    fn paint(&mut self, tree: &UiTree, list: &mut UiDrawList) -> Result<(), TextError> {
        if let Some(root) = tree.root() {
            self.draw_control_tree(tree, root, &[], list)?;
        }
        Ok(())
    }

    /// Draw a subtree while reserving specified subtrees for host painting.
    pub fn draw_control_tree(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        skip: &[NodeId],
        list: &mut UiDrawList,
    ) -> Result<(), TextError> {
        self.draw_control_tree_marked(tree, root, skip, None, list)
            .map(|_| ())
    }

    /// As [Self::draw_control_tree], returning the draw-list length right after `mark`'s subtree was
    /// painted (`None` when it was not: hidden, skipped or outside `root`). A host inserts what the
    /// control shows at that index to keep the control's place in the drawing order (LAY-002): later
    /// controls draw over it.
    pub fn draw_control_tree_marked(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        skip: &[NodeId],
        mark: Option<NodeId>,
        list: &mut UiDrawList,
    ) -> Result<Option<usize>, TextError> {
        let mut frame = if std::mem::replace(&mut self.drawing, true) {
            self.text.continue_frame(list)
        } else {
            self.text.begin_frame(list)
        };
        frame.text_lines = self.text_lines.as_mut();
        paint::draw(
            (root, skip, mark),
            &mut frame,
            tree,
            &mut *self.strings,
            self.settings,
            &self.entry_focus,
        )
    }

    /// Draw host text using the same font and atlas as layout controls.
    pub fn draw_overlay_text(
        &mut self,
        list: &mut UiDrawList,
        font: &cs_formats::layout::Font,
        scale: f32,
        text: &str,
        (options, clip): (crate::text::TextDraw, Option<[f32; 4]>),
    ) -> Result<(), TextError> {
        let mut frame = if std::mem::replace(&mut self.drawing, true) {
            self.text.continue_frame(list)
        } else {
            self.text.begin_frame(list)
        };
        let first = frame.draw_list().quads.len();
        frame.draw(font, scale, text, options)?;
        if let Some(clip) = clip {
            paint::edit_tail(&mut frame, first, |quad| clip_quad(quad, clip));
        }
        Ok(())
    }

    fn slider_geometry(&self, tree: &UiTree, id: NodeId) -> Option<slider::Geometry> {
        let mut geometry = slider_geometry(tree, id)?;
        geometry.classic = self.settings.slider_classic_offset;
        Some(geometry)
    }

    fn mouse_button(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        input: &UiInput,
        rule: HoverRule,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(node) = tree.node_mut(id) else {
            return false;
        };
        let pass = ButtonPass {
            input,
            previous_cursor: self.previous_cursor,
            rule,
            dt: self.dt,
            repeat_delay: seconds(self.settings.repeat_delay, 0.5),
        };
        let used = push_button(node, id, pass, events);
        if matches!(rule, HoverRule::Level(true)) {
            self.level_hovered.push(id);
        }
        used
    }

    fn mouse_tree(
        &mut self,
        tree: &mut UiTree,
        id: NodeId,
        input: &UiInput,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(node) = tree.node(id) else { return false };
        let ControlState::Tree(state) = &node.control else {
            return false;
        };
        let active = state.active_button;
        let point = input
            .cursor
            .filter(|&p| crate::placement::contains(tree::clip(node.rect), p));
        let rows = tree::rows(tree, id, &mut self.text, &mut *self.strings);
        let button_under = point.and_then(|p| {
            rows.iter()
                .find_map(|row| row.button_at(tree, p).map(|button| (row.id, button)))
        });
        if let Some((row, button)) = active.or(button_under) {
            let old_event_count = events.len();
            let over = button_under == Some((row, button));
            let used = self.mouse_button(tree, button, input, HoverRule::Level(over), events);
            let held = tree.node(button).is_some_and(
                |node| matches!(&node.control, ControlState::Button(button) if button.held.is_some()),
            );
            if let Some(ControlState::Tree(state)) = tree.node_mut(id).map(|node| &mut node.control) {
                state.active_button = held.then_some((row, button));
            }
            self.set_capture(id, held);
            if events
                .iter()
                .skip(old_event_count)
                .any(|event| *event == (UiEvent::Click { node: button }))
                && rows
                    .iter()
                    .any(|entry| entry.id == row && entry.expandable && entry.button == Some(button))
                && let Some(ControlState::TreeNode(state)) = tree.node_mut(row).map(|node| &mut node.control)
            {
                state.expanded = !state.expanded;
                events.push(UiEvent::TreeExpanded {
                    node: row,
                    expanded: state.expanded,
                });
            }
            if used {
                return true;
            }
        }
        if input.left.press
            && let Some(row) =
                point.and_then(|p| rows.iter().find(|row| crate::placement::contains(row.hit, p)))
            && let Some(ControlState::Tree(state)) = tree.node_mut(id).map(|node| &mut node.control)
        {
            if state.selected != Some(row.id) {
                state.selected = Some(row.id);
                events.push(UiEvent::TreeSelected {
                    node: id,
                    selected: row.id,
                });
            }
            return true;
        }
        false
    }

    fn set_capture(&mut self, id: NodeId, held: bool) {
        if held {
            self.capture = Some(id);
        } else if self.capture == Some(id) {
            self.capture = None;
        }
    }

    fn slider_changed(tree: &mut UiTree, id: NodeId, events: &mut Vec<UiEvent>) {
        let Some(node) = tree.node(id) else { return };
        let ControlState::Slider(slider) = &node.control else {
            return;
        };
        let value = slider.value();
        events.push(UiEvent::ValueChanged { node: id, value });
        if let Some(scrollbar) = node.parent().filter(|&id| {
            tree.node(id)
                .is_some_and(|node| matches!(node.kind, NodeKind::Scrollbar { .. }))
        }) {
            events.push(UiEvent::ValueChanged {
                node: scrollbar,
                value,
            });
            if let Some(list) = list_for_scrollbar(tree, scrollbar)
                && let Some(ControlState::List(list)) = tree.node_mut(list).map(|node| &mut node.control)
            {
                list.set_first_row(value.max(0) as usize);
            }
        }
    }

    fn prepare_list(&mut self, tree: &mut UiTree, id: NodeId) {
        let Some((bar, count, row, visible)) = tree.node(id).and_then(|node| {
            let ControlState::List(list) = &node.control else {
                return None;
            };
            let bar = list_scrollbar(tree, id)?;
            let visible =
                list_geometry(tree, id, &mut self.text).is_some_and(|geometry| list.needs_scroll(geometry));
            Some((bar, list.rows().len(), list.first_row(), visible))
        }) else {
            return;
        };
        if let Some(slider) = scrollbar_slider(tree, bar)
            && let Some(ControlState::Slider(slider)) = tree.node_mut(slider).map(|node| &mut node.control)
        {
            slider.set(
                0,
                count.min(i32::MAX as usize) as i32,
                row.min(i32::MAX as usize) as i32,
            );
        }
        if let Some(ControlState::List(list)) = tree.node_mut(id).map(|node| &mut node.control)
            && !visible
        {
            list.set_first_row(0);
        }
    }

    fn pointer_visible(&mut self, tree: &UiTree, id: NodeId) -> bool {
        let mut child = id;
        while let Some(parent) = tree.node(child).and_then(|node| node.parent()) {
            let Some(node) = tree.node(parent) else { break };
            if node.pointer_children {
                child = parent;
                continue;
            }
            match node.kind {
                NodeKind::Button { .. }
                | NodeKind::Image { .. }
                | NodeKind::Entry(_)
                | NodeKind::Static
                | NodeKind::Progress { .. }
                | NodeKind::Slider { .. }
                | NodeKind::Tooltip => return false,
                NodeKind::Tree
                    if !tree
                        .node(child)
                        .is_some_and(|child| matches!(child.kind, NodeKind::Button { .. })) =>
                {
                    return false;
                }
                NodeKind::List { .. } if list_scrollbar(tree, parent) == Some(child) => {
                    if let (ControlState::List(list), Some(geometry)) =
                        (&node.control, list_geometry(tree, parent, &mut self.text))
                        && !list.needs_scroll(geometry)
                    {
                        return false;
                    }
                }
                _ => {}
            }
            child = parent;
        }
        true
    }
}

impl UiBehaviour for Controls {
    fn button_timing(&self) -> (f64, f64) {
        (self.dt, seconds(self.settings.repeat_delay, 0.5))
    }

    fn begin_frame(&mut self, input: &UiInput, dt: f64) {
        self.previous_cursor = self.input.cursor;
        self.input = input.pointer_only();
        self.dt = seconds(dt, 0.0);
        self.level_hovered.clear();
        self.entry_focus.advance(self.dt, self.settings);
    }

    fn sync_platform(&mut self, tree: Option<&mut UiTree>, platform: &mut dyn crate::UiPlatform) {
        self.entry_focus
            .sync(tree, platform, &mut self.text, self.settings);
    }

    fn key(
        &mut self,
        tree: &mut UiTree,
        event: &crate::input::KeyboardEvent,
        platform: &mut dyn crate::UiPlatform,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        self.entry_focus.key(tree, event, platform, events)
    }

    fn pointer_capture(&self) -> Option<NodeId> {
        self.capture
    }

    fn cancel_pointer_capture(&mut self, tree: &mut UiTree, id: NodeId) {
        cancel_capture(tree, id);
        self.set_capture(id, false);
    }

    fn mouse(&mut self, tree: &mut UiTree, id: NodeId, input: &UiInput, events: &mut Vec<UiEvent>) -> bool {
        if self
            .capture
            .is_some_and(|captured| captured != id && tree.is_visible(captured))
            || !self.pointer_visible(tree, id)
        {
            return false;
        }
        let Some(node) = tree.node(id) else { return false };
        let over = input.cursor.is_some_and(|point| node.hit_test(point));
        let parent = node.parent();
        let disabled = node.disabled;
        if disabled
            || node.ignores_input
            || parent
                .and_then(|id| tree.node(id))
                .is_some_and(|node| node.disabled || node.ignores_input)
        {
            if disabled {
                rest_disabled_button(tree, id);
            } else {
                cancel_capture(tree, id);
            }
            self.set_capture(id, false);
            return false;
        }
        if over && node.right_click && input.right.press {
            events.push(UiEvent::RightClick { node: id });
            return true;
        }
        if over && node.click_on_press && input.left.press && matches!(node.kind, NodeKind::Image { .. }) {
            events.push(UiEvent::Down { node: id });
            return true;
        }
        let click_on_press = node.click_on_press && input.left.press;
        match node.kind {
            NodeKind::Button { .. } => {
                let from = events.len();
                let used = self.mouse_button(tree, id, input, HoverRule::Edge, events);
                let held = tree.node(id).is_some_and(
                    |node| matches!(&node.control, ControlState::Button(button) if button.held.is_some()),
                );
                self.set_capture(id, held);
                if let Some(bar) = parent
                    && let Some(slider) = scrollbar_slider(tree, bar)
                    && let Some(node) = tree.node(id).filter(|node| node.role <= 1)
                    && events
                        .iter()
                        .skip(from)
                        .any(|event| matches!(event, UiEvent::Down { .. } | UiEvent::Repeat { .. }))
                {
                    let role = node.role;
                    if let Some(list) = list_for_scrollbar(tree, bar) {
                        self.prepare_list(tree, list);
                    }
                    if let Some(ControlState::Scrollbar(state)) = tree.node(bar).map(|node| &node.control) {
                        let delta = if role == 0 {
                            -state.line.max(0)
                        } else {
                            state.line.max(0)
                        };
                        if step_slider(tree, slider, delta) {
                            Self::slider_changed(tree, slider, events);
                        }
                    }
                }
                used
            }
            NodeKind::Static | NodeKind::Area { .. } => static_area::mouse(node, id, input, events),
            NodeKind::Text(_) => text::mouse(node, id, input, events),
            NodeKind::Entry(_) => {
                let (used, dragging) = self.entry_focus.mouse(tree, id, input, over, &mut self.text);
                self.set_capture(id, dragging);
                used
            }
            NodeKind::Slider { .. } => {
                if let Some(list) = parent.and_then(|bar| list_for_scrollbar(tree, bar)) {
                    self.prepare_list(tree, list);
                }
                let Some(geometry) = self.slider_geometry(tree, id) else {
                    return false;
                };
                let Some(ControlState::Slider(state)) = tree.node_mut(id).map(|node| &mut node.control)
                else {
                    return false;
                };
                let (used, changed) = state.mouse(geometry, input);
                self.set_capture(id, state.drag.is_some());
                if changed {
                    Self::slider_changed(tree, id, events);
                }
                if used && click_on_press {
                    events.push(UiEvent::Click { node: id });
                }
                used
            }
            NodeKind::List { .. } => {
                let Some(geometry) = list_geometry(tree, id, &mut self.text) else {
                    return false;
                };
                let Some(ControlState::List(state)) = tree.node_mut(id).map(|node| &mut node.control) else {
                    return false;
                };
                let used = state.mouse(id, geometry, input, events);
                if used && click_on_press {
                    events.push(UiEvent::Click { node: id });
                }
                used
            }
            NodeKind::Tree => self.mouse_tree(tree, id, input, events),
            _ => false,
        }
    }

    fn tooltip_text(
        &mut self,
        tree: &UiTree,
        id: NodeId,
        point: crate::input::CursorPosition,
    ) -> Option<TextValue> {
        let node = tree.node(id)?;
        if !self.pointer_visible(tree, id) || !node.hit_test(point) {
            return None;
        }
        if let ControlState::List(state) = &node.control
            && let Some(geometry) = list_geometry(tree, id, &mut self.text)
            && let Some(row) = state.row_at(point, geometry).and_then(|i| state.rows().get(i))
            && let Some(tooltip) = &row.tooltip
        {
            return Some(tooltip.clone());
        }
        node.tooltip.clone()
    }

    fn wheel(&mut self, tree: &mut UiTree, wheel: [f32; 2], events: &mut Vec<UiEvent>) {
        let Some(point) = self.input.cursor else { return };
        let [horizontal, vertical] = wheel;
        let Some(id) = tree
            .visible_nodes()
            .rev()
            .filter_map(|(id, node)| {
                (!node.disabled
                    && !node.ignores_input
                    && node.hit_test(point)
                    && matches!(node.kind, NodeKind::List { .. } | NodeKind::Scrollbar { .. }))
                .then_some(id)
            })
            .find(|&id| self.pointer_visible(tree, id))
        else {
            return;
        };
        self.prepare_list(tree, id);
        let bar = list_scrollbar(tree, id).filter(|&bar| {
            tree.is_visible(bar) && matches!(tree.node(id).map(|node| &node.control), Some(ControlState::List(state))
                if list_geometry(tree, id, &mut self.text).is_some_and(|geometry| state.needs_scroll(geometry)))
        }).or_else(|| scrollbar_slider(tree, id).map(|_| id));
        if let Some(bar) = bar {
            if let Some(list) = list_for_scrollbar(tree, bar) {
                self.prepare_list(tree, list);
            }
            let Some(slider) = scrollbar_slider(tree, bar) else {
                return;
            };
            let Some(node) = tree.node_mut(bar) else { return };
            if let ControlState::Scrollbar(state) = &mut node.control {
                let notches =
                    if matches!(node.kind, NodeKind::Scrollbar { vertical: false }) && horizontal != 0.0 {
                        horizontal
                    } else {
                        vertical
                    };
                let delta = state.wheel(notches);
                if delta != 0 && step_slider(tree, slider, delta) {
                    Self::slider_changed(tree, slider, events);
                }
            }
        } else if let Some(ControlState::List(state)) = tree.node_mut(id).map(|node| &mut node.control) {
            state.wheel(vertical, id, events);
        }
    }

    fn tick(&mut self, tree: &mut UiTree, dt: f64, _events: &mut Vec<UiEvent>) {
        // A higher-priority window can consume the release before it reaches this control.
        if let Some(id) = self
            .capture
            .filter(|&id| tree.node(id).is_some() && (!tree.is_visible(id) || !self.input.left.held))
        {
            cancel_capture(tree, id);
            self.capture = None;
        }
        let dt = seconds(dt, 0.0);
        let pointer_suspended = tree.pointer_suspended;
        let ids: Vec<_> = tree.visible_nodes().map(|(id, _)| id).collect();
        for id in ids {
            let Some(node) = tree.node_mut(id) else { continue };
            match &mut node.control {
                ControlState::Image(state) if matches!(node.kind, NodeKind::Image { animated: true, .. }) => {
                    state.tick(dt)
                }
                ControlState::Button(state) => {
                    // A tree's row button follows the cursor every frame; every other button keeps its hover until a
                    // pass reaches it as the cursor crosses out (UIS-030, `mouse_button`).
                    if state.level_hover && !pointer_suspended && !self.level_hovered.contains(&id) {
                        state.hovered = false;
                        if node.button_visual == ButtonVisual::Hover {
                            node.button_visual = ButtonVisual::Normal;
                        }
                    }
                    if node.button_visual == ButtonVisual::Blinking {
                        state.tick(dt, blink_period(self.settings));
                    }
                }
                ControlState::Progress(state) => state.tick(dt),
                ControlState::List(_) => self.prepare_list(tree, id),
                _ => {}
            }
        }
    }

    fn finish_frame(&mut self, windows: &WindowManager, messages: &MessageBoxes, events: &mut Vec<UiEvent>) {
        self.tooltip.update(
            self.input.cursor,
            windows.tooltip(),
            self.dt,
            self.pointer_tooltip_delay(),
        );
        let overlay = tooltip::layout(windows, self.tooltip_layout.as_ref())
            .filter(|_| {
                self.tooltip
                    .ready(seconds(self.settings.tooltip_delay, 0.3))
                    .is_some()
            })
            .and_then(tooltip::background_asset);
        let trees = || {
            windows
                .visible()
                .map(|(_, window)| &window.tree)
                .chain(messages.visible().map(|message| &message.tree))
        };
        if let Some(id) = self.capture
            && !trees().any(|tree| tree.is_visible(id))
        {
            self.capture = None;
        }
        let layouts = windows
            .registered_layouts()
            .map(|layout| &layout.root)
            .chain(self.tooltip_layout.iter());
        self.textures.update(
            layouts,
            trees(),
            overlay,
            self.dt,
            seconds(self.settings.linger_seconds, 30.0),
            events,
        );
    }

    fn begin_draw(&mut self) {
        self.drawing = false;
        if let Some(lines) = &mut self.text_lines {
            lines.clear();
        }
        if let Some(windows) = &mut self.window_quads {
            windows.clear();
        }
    }

    fn draw_tree(&mut self, tree: &UiTree, list: &mut UiDrawList) {
        if let Err(error) = self.paint(tree, list) {
            tracing::warn!(%error, "UI control draw failed");
        }
    }

    fn window_drawn(&mut self, window: WindowId, quads: std::ops::Range<usize>) {
        if let Some(windows) = &mut self.window_quads {
            windows.push((window, quads));
        }
    }

    fn draw_overlay(&mut self, overlay: UiOverlay, windows: &WindowManager, list: &mut UiDrawList) {
        if overlay != UiOverlay::ScreenTooltip {
            return;
        }
        let Some((cursor, target)) = self.tooltip.ready(seconds(self.settings.tooltip_delay, 0.3)) else {
            return;
        };
        let Some(value) = resolve(&target.text, &mut *self.strings) else {
            return;
        };
        let colour = target.colour;
        if let Err(error) = self.draw_pointer_tooltip(windows, list, cursor, &value, colour) {
            tracing::warn!(%error, "tooltip draw failed");
        }
    }
}

fn child_role(tree: &UiTree, id: NodeId, role: u32, kind: fn(&NodeKind) -> bool) -> Option<NodeId> {
    tree.node(id)?.children().iter().rev().copied().find(|&child| {
        tree.node(child)
            .is_some_and(|node| node.role == role && kind(&node.kind))
    })
}

fn image_role(tree: &UiTree, id: NodeId, role: u32) -> Option<NodeId> {
    child_role(tree, id, role, |kind| matches!(kind, NodeKind::Image { .. }))
}

fn list_scrollbar(tree: &UiTree, id: NodeId) -> Option<NodeId> {
    if !matches!(tree.node(id)?.kind, NodeKind::List { .. }) {
        return None;
    }
    child_role(tree, id, 0, |kind| matches!(kind, NodeKind::Scrollbar { .. }))
}

fn list_for_scrollbar(tree: &UiTree, bar: NodeId) -> Option<NodeId> {
    let id = tree.node(bar)?.parent()?;
    (list_scrollbar(tree, id) == Some(bar)).then_some(id)
}

fn scrollbar_slider(tree: &UiTree, id: NodeId) -> Option<NodeId> {
    if !matches!(tree.node(id)?.kind, NodeKind::Scrollbar { .. }) {
        return None;
    }
    child_role(tree, id, 0, |kind| matches!(kind, NodeKind::Slider { .. }))
}

/// UIS-037 (Q-2003, Q-2005): whether the slider's track takes the slider's own rectangle: once the slider has been
/// resized, its size differing from the layout's now or at any frame before. A move of the window, a group or the
/// slider keeps its size, so it never counts.
fn track_fitted(tree: &UiTree, id: NodeId) -> bool {
    let Some(node) = tree.node(id) else {
        return false;
    };
    matches!(&node.control, ControlState::Slider(state) if state.fitted)
        || tree
            .layout_rect(id)
            .is_some_and(|layout| size(layout) != size(node.rect))
}

/// The slider's track (UIS-037): the slider's own rectangle once it has been resized (Q-2003); before that, as at
/// load, its track image's own rectangle, or the slider's when it has none (Q-2005).
fn slider_track(tree: &UiTree, id: NodeId) -> Option<Rect> {
    let node = tree.node(id)?;
    if track_fitted(tree, id) {
        return Some(node.rect);
    }
    Some(
        image_role(tree, id, 0)
            .and_then(|id| tree.node(id))
            .map_or(node.rect, |node| node.rect),
    )
}

fn slider_geometry(tree: &UiTree, id: NodeId) -> Option<slider::Geometry> {
    let node = tree.node(id)?;
    let NodeKind::Slider { vertical } = node.kind else {
        return None;
    };
    let thumb = tree.node(image_role(tree, id, 1)?)?.rect;
    Some(slider::Geometry {
        track: slider_track(tree, id)?,
        thumb,
        vertical,
        classic: false,
    })
}

/// UIS-037 (Q-2003, Q-2005): records each slider that has been resized, and sets its track image (its role-0 image)
/// to the slider's own rectangle, with any drag rectangle it has, so the node agrees with where the track is drawn
/// and used. A slider never resized keeps its track image where the layout and any moves put it.
pub(crate) fn fit_slider_tracks(tree: &mut UiTree) {
    let fitted: Vec<_> = tree
        .nodes()
        .filter(|&(id, node)| matches!(node.kind, NodeKind::Slider { .. }) && track_fitted(tree, id))
        .map(|(id, node)| (id, image_role(tree, id, 0), node.rect))
        .collect();
    for (slider, track, rect) in fitted {
        if let Some(ControlState::Slider(state)) = tree.node_mut(slider).map(|node| &mut node.control) {
            state.fitted = true;
        }
        if let Some(node) = track.and_then(|track| tree.node_mut(track)) {
            node.rect = rect;
            node.drag = node.drag.map(|_| rect);
        }
    }
}

fn step_slider(tree: &mut UiTree, id: NodeId, delta: i32) -> bool {
    match tree.node_mut(id).map(|node| &mut node.control) {
        Some(ControlState::Slider(state)) => state.step(delta),
        _ => false,
    }
}

fn list_geometry(tree: &UiTree, id: NodeId, metrics: &mut impl TextMetrics) -> Option<list::Geometry> {
    let node = tree.node(id)?;
    let (NodeKind::List { font, .. }, ControlState::List(state)) = (&node.kind, &node.control) else {
        return None;
    };
    let scale = tree.scale();
    let (cell, advance) = if let Some(height) = state.row_height(scale.factor() as f32) {
        (height, height)
    } else {
        let cell = metrics
            .measure(font, scale.factor() as f32, "")
            .line_height
            .round() as i32;
        (cell, cell.saturating_add(scale.pixels(state.spacing)).max(1))
    };
    Some(list::Geometry {
        rect: node.rect,
        cell,
        advance,
    })
}

/// LAY-002 (Q-1564): a string ID shows what the lookup gives, the same in every build. With strings loaded the
/// lookup follows STR-004, so an ID that does not resolve shows `[the.id]`; with no strings loaded at all it gives
/// `None` and the control shows nothing.
fn resolve(value: &TextValue, strings: &mut StringLookup) -> Option<String> {
    match value {
        TextValue::Literal(value) => Some(value.clone()),
        TextValue::Id(id) => strings(id),
    }
}

fn sound(asset: &Option<String>, events: &mut Vec<UiEvent>) {
    if let Some(asset) = asset {
        events.push(UiEvent::PlaySound { asset: asset.clone() });
    }
}

fn seconds(value: f64, default: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        default
    }
}

fn blink_period(settings: ControlSettings) -> f64 {
    if (0.0..=f64::MAX / 2.0).contains(&settings.blink_period) && settings.blink_period > 0.0 {
        settings.blink_period
    } else {
        0.5
    }
}

fn fill(list: &mut UiDrawList, rect: [f32; 4], colour: u32) {
    let [l, t, r, b] = rect;
    if l < r && t < b {
        list.quads.push(UiQuad {
            rect,
            colour,
            texture: UiTexture::Solid,
            filter: UiFilter::Point,
            uv: [0.0, 0.0, 1.0, 1.0],
        });
    }
}

fn outline(list: &mut UiDrawList, [l, t, r, b]: [f32; 4], colour: u32) {
    if l < r && t < b {
        fill(list, [l, t, r, (t + 1.0).min(b)], colour);
        fill(list, [l, (t + 1.0).max(b - 1.0), r, b], colour);
        fill(list, [l, t + 1.0, (l + 1.0).min(r), b - 1.0], colour);
        fill(list, [(l + 1.0).max(r - 1.0), t + 1.0, r, b - 1.0], colour);
    }
}

fn clip_quad(quad: &mut UiQuad, [x0, y0, x1, y1]: [f32; 4]) -> bool {
    let [l, t, r, b] = quad.rect;
    let [u0, v0, u1, v1] = quad.uv;
    let rect @ [left, top, right, bottom] = [l.max(x0), t.max(y0), r.min(x1), b.min(y1)];
    if left >= right || top >= bottom {
        return false;
    }
    let u = |x| u0 + (u1 - u0) * (x - l) / (r - l);
    let v = |y| v0 + (v1 - v0) * (y - t) / (b - t);
    quad.rect = rect;
    quad.uv = [u(left), v(top), u(right), v(bottom)];
    true
}

/// One mouse pass over a push button (UIS-030).
pub(crate) struct ButtonPass<'a> {
    pub input: &'a UiInput,
    /// The cursor of the frame before `input`'s, for the edge-triggered leave.
    pub previous_cursor: Option<crate::input::CursorPosition>,
    pub rule: HoverRule,
    pub dt: f64,
    pub repeat_delay: f64,
}

/// UIS-030's push button on one mouse pass, for windows and message boxes (UIS-051) alike. Each button keeps its own
/// hover: a hover does not end the walk (UIS-021), so overlapping buttons may both show it (Q-2043). Returns whether
/// the button acted.
pub(crate) fn push_button(
    node: &mut UiNode,
    id: NodeId,
    pass: ButtonPass<'_>,
    events: &mut Vec<UiEvent>,
) -> bool {
    let ButtonPass {
        input,
        previous_cursor,
        rule,
        dt,
        repeat_delay,
    } = pass;
    // UIS-030: the hover ends only on a pass that sees the cursor cross out of the rectangle, the previous frame's
    // cursor inside and this frame's outside; a pass that never reaches the button changes nothing.
    let (inside, crossed_out) = match rule {
        HoverRule::Edge => {
            let hit = |point: Option<crate::input::CursorPosition>| point.is_some_and(|p| node.hit_test(p));
            let inside = hit(input.cursor);
            (inside, !inside && hit(previous_cursor))
        }
        HoverRule::Level(over) => (over, !over),
    };
    let (NodeKind::Button { mode, .. }, ControlState::Button(state)) = (&node.kind, &mut node.control) else {
        return false;
    };
    if node.button_visual == ButtonVisual::Disabled {
        state.held = None;
        state.hovered = false;
        return false;
    }
    state.level_hover = matches!(rule, HoverRule::Level(_));
    let mouse = button::ButtonInput {
        id,
        mode: *mode,
        over: inside,
        leaves: crossed_out,
        input,
        dt,
        repeat_delay,
        sounds: &node.sounds,
    };
    let used = state.mouse(mouse, events);
    if node.button_visual != ButtonVisual::Blinking {
        // UIS-030 (Q-2502): a hold whose cursor left, or came back before the repeat delay, shows normal.
        node.button_visual = state.look();
    }
    used
}

/// UIS-030A (Q-2528): a behaviour sets a button's checked state, and its look follows at once, by the pass's rule
/// (#219): checked, it draws pressed; cleared, it draws hover with the cursor on it and normal otherwise, so no pressed
/// look a pass gave it while it was checked stays. A press in progress keeps its own rules (Q-2502): held down it stays
/// pressed. Disabled and blinking looks are the behaviour's and stay (Q-2474). Other nodes are left as they are.
pub(crate) fn set_button_checked(node: &mut UiNode, checked: bool) {
    let ControlState::Button(button) = &mut node.control else {
        return;
    };
    button.set_checked(checked);
    if !matches!(
        node.button_visual,
        ButtonVisual::Disabled | ButtonVisual::Blinking
    ) {
        node.button_visual = button.look();
    }
}

pub(crate) fn cancel_capture(tree: &mut UiTree, id: NodeId) {
    let Some(node) = tree.node_mut(id) else { return };
    match &mut node.control {
        ControlState::Button(button) => {
            button.held = None;
            if node.button_visual == ButtonVisual::Pressed && !button.checked() {
                node.button_visual = ButtonVisual::Normal;
            }
        }
        ControlState::Slider(slider) => slider.drag = None,
        ControlState::Entry(entry) => entry.dragging = false,
        ControlState::Tree(tree_state) => {
            if let Some((_, button)) = tree_state.active_button.take() {
                cancel_capture(tree, button);
            }
        }
        _ => {}
    }
}

/// UIS-030 (Q-2474): a disabled button takes no input. Its press and hover end, so enabled again it draws normal
/// until a pass reaches it; `checked` and blinking stay its behaviour's.
pub(crate) fn rest_disabled_button(tree: &mut UiTree, id: NodeId) {
    cancel_capture(tree, id);
    if let Some(node) = tree.node_mut(id)
        && let ControlState::Button(button) = &mut node.control
    {
        button.hovered = false;
        if node.button_visual == ButtonVisual::Hover {
            node.button_visual = ButtonVisual::Normal;
        }
    }
}

/// A node of a hidden window: its button back to normal ([`reset_button_for_hide`]) and any drag dropped.
pub(crate) fn reset_for_hide(node: &mut UiNode) {
    match &mut node.control {
        ControlState::Button(_) => reset_button_for_hide(node),
        ControlState::Slider(slider) => slider.drag = None,
        ControlState::Entry(entry) => entry.dragging = false,
        ControlState::Tree(tree) => tree.active_button = None,
        _ => {}
    }
    if !matches!(node.control, ControlState::Button(_)) && node.button_visual != ButtonVisual::Blinking {
        node.button_visual = ButtonVisual::Normal;
    }
}

/// UIS-030 (Q-2088): a push button inside a hidden window or control goes back to normal: its hover and press end,
/// so a re-shown button draws normal until a pass reaches it. A checked toggle stays checked and drawn pressed;
/// disabled and blinking visuals are their behaviour's to change, so they stay.
pub(crate) fn reset_button_for_hide(node: &mut UiNode) {
    let ControlState::Button(button) = &mut node.control else {
        return;
    };
    button.reset_for_hide(node.button_visual == ButtonVisual::Blinking);
    if !matches!(
        node.button_visual,
        ButtonVisual::Disabled | ButtonVisual::Blinking
    ) {
        node.button_visual = if button.checked() {
            ButtonVisual::Pressed
        } else {
            ButtonVisual::Normal
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lay_002_q1564_unresolved_id_shows_what_the_lookup_gives_in_every_build() {
        let id: StringId = "ui.missing".parse().unwrap();
        // No strings loaded at all: the control shows nothing, in a `dev` feature build too.
        let mut none_loaded = |_: &StringId| None;
        assert_eq!(resolve(&TextValue::Id(id.clone()), &mut none_loaded), None);
        // Strings loaded: STR-004's bracketed ID, shown as given.
        let mut bracketed = |id: &StringId| Some(format!("[{}]", id.as_str()));
        assert_eq!(
            resolve(&TextValue::Id(id.clone()), &mut bracketed).as_deref(),
            Some("[ui.missing]")
        );
        let mut found = |_: &StringId| Some("Found".to_owned());
        assert_eq!(resolve(&TextValue::Id(id), &mut found).as_deref(), Some("Found"));
        let literal = TextValue::Literal("ui.missing".into());
        assert_eq!(resolve(&literal, &mut none_loaded).as_deref(), Some("ui.missing"));
    }

    #[test]
    fn lay_002_a_marked_control_keeps_its_place_in_the_drawing_order() {
        let layout = cs_formats::layout::read(
            b"format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,200,200]\n\
              [[root.children]]\nkind='image'\nid='back'\nrect=[0,0,200,200]\ntexture='ui/back.png'\n\
              [[root.children]]\nkind='area'\nid='model'\narea_kind=0\nrect=[20,20,120,180]\n\
              [[root.children.children]]\nkind='image'\nid='inner'\nrect=[0,0,10,10]\ntexture='ui/inner.png'\n\
              [[root.children]]\nkind='image'\nid='frame'\nrect=[110,20,150,60]\ntexture='ui/frame.png'",
        )
        .unwrap();
        let mut tree = UiTree::new(&layout.root, crate::placement::UiScale::default());
        let mut controls = Controls::new(
            crate::text::TextEngine::new(Default::default(), |_| None).unwrap(),
            Default::default(),
        );
        let root = tree.root().unwrap();
        let model = tree.find(["model"]).unwrap();
        let mut draws = UiDrawList::default();
        let at = controls
            .draw_control_tree_marked(&tree, root, &[], Some(model), &mut draws)
            .unwrap();
        let assets: Vec<_> = draws
            .quads
            .iter()
            .filter_map(|quad| quad.texture.asset_id())
            .collect();
        assert_eq!(assets, ["ui/back.png", "ui/inner.png", "ui/frame.png"]);
        // After the area's own subtree, before the later sibling that overlaps it.
        assert_eq!(at, Some(2));

        tree.set_hidden(model, true);
        let mut draws = UiDrawList::default();
        let at = controls
            .draw_control_tree_marked(&tree, root, &[], Some(model), &mut draws)
            .unwrap();
        assert_eq!(at, None);
    }

    fn drawn_assets(controls: &mut Controls, tree: &UiTree) -> Vec<String> {
        let mut draws = UiDrawList::default();
        controls
            .draw_control_tree(tree, tree.root().unwrap(), &[], &mut draws)
            .unwrap();
        draws
            .quads
            .iter()
            .filter_map(|quad| quad.texture.asset_id().map(str::to_owned))
            .collect()
    }

    fn pointer(x: f64, press: bool) -> UiInput {
        UiInput {
            cursor: Some(crate::input::CursorPosition { x, y: 10.0 }),
            left: crate::input::MouseButtonState {
                press,
                held: press,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    // UIS-030 (Q-2474): a disabled button draws its disabled image (role 3) when it has one, whichever behaviour
    // disabled it, and its normal image when it has none; enabled again it draws normal, a hover from before ended.
    // A button that only ignores input for a while keeps its look and takes no press.
    #[test]
    fn uis_030_q2474_a_disabled_button_draws_its_disabled_image() {
        let mut source =
            String::from("format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,200,200]\n");
        for (id, x, roles) in [("with", 0, 4), ("without", 40, 3), ("busy", 80, 4)] {
            source += &format!(
                "[[root.children]]\nkind='button'\nid='{id}'\nrect=[{x},0,{},20]\n",
                x + 30
            );
            for role in 0..roles {
                source += &format!(
                    "[[root.children.children]]\nkind='image'\nid=''\nrect=[0,0,30,20]\nrole={role}\n\
                     texture='ui/{id}_{role}.png'\n"
                );
            }
        }
        let layout = cs_formats::layout::read(source.as_bytes()).unwrap();
        let mut tree = UiTree::new(&layout.root, crate::placement::UiScale::default());
        let mut controls = Controls::new(
            crate::text::TextEngine::new(Default::default(), |_| None).unwrap(),
            Default::default(),
        );
        let [with, without, busy] = ["with", "without", "busy"].map(|id| tree.find([id]).unwrap());
        assert_eq!(
            drawn_assets(&mut controls, &tree),
            ["ui/with_0.png", "ui/without_0.png", "ui/busy_0.png"]
        );

        // Disabled by setting the flag alone, the visual left as it was.
        for id in [with, without] {
            tree.node_mut(id).unwrap().disabled = true;
        }
        tree.node_mut(busy).unwrap().ignores_input = true;
        assert_eq!(
            drawn_assets(&mut controls, &tree),
            ["ui/with_3.png", "ui/without_0.png", "ui/busy_0.png"]
        );
        let mut events = Vec::new();
        let press = pointer(95.0, true);
        controls.begin_frame(&press, 0.0);
        assert!(!controls.mouse(&mut tree, busy, &press, &mut events));
        assert!(events.is_empty(), "{events:?}");
        assert_eq!(drawn_assets(&mut controls, &tree)[2], "ui/busy_0.png");

        // Hovered, then disabled: the pass that sees the cursor leave ends the hover, so enabled again it is normal.
        tree.node_mut(with).unwrap().disabled = false;
        let over = pointer(15.0, false);
        controls.begin_frame(&over, 0.0);
        controls.mouse(&mut tree, with, &over, &mut events);
        assert_eq!(drawn_assets(&mut controls, &tree)[0], "ui/with_2.png");
        tree.node_mut(with).unwrap().disabled = true;
        assert_eq!(drawn_assets(&mut controls, &tree)[0], "ui/with_3.png");
        let away = pointer(150.0, false);
        controls.begin_frame(&away, 0.0);
        assert!(!controls.mouse(&mut tree, with, &away, &mut events));
        for id in [with, without] {
            tree.node_mut(id).unwrap().disabled = false;
        }
        assert_eq!(
            drawn_assets(&mut controls, &tree),
            ["ui/with_0.png", "ui/without_0.png", "ui/busy_0.png"]
        );
    }

    /// A push button, a toggle and a repeating push button side by side, each with its normal, pressed and hover
    /// images `ui/<id>_<role>.png`.
    fn press_fixture() -> (UiTree, Controls) {
        button_fixture(
            &[
                ("push", 0, "push"),
                ("toggle", 40, "toggle"),
                ("repeat", 80, "push"),
            ],
            3,
        )
    }

    /// Buttons `(id, left, mode)`, 30 × 20, each with images `ui/<id>_<role>.png` for roles below `roles`.
    fn button_fixture(buttons: &[(&str, i32, &str)], roles: u32) -> (UiTree, Controls) {
        let mut source =
            String::from("format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,200,200]\n");
        for &(id, x, mode) in buttons {
            source += &format!(
                "[[root.children]]\nkind='button'\nid='{id}'\nmode='{mode}'\nrect=[{x},0,{},20]\n",
                x + 30
            );
            for role in 0..roles {
                source += &format!(
                    "[[root.children.children]]\nkind='image'\nid=''\nrect=[0,0,30,20]\nrole={role}\n\
                     texture='ui/{id}_{role}.png'\n"
                );
            }
        }
        let layout = cs_formats::layout::read(source.as_bytes()).unwrap();
        let tree = UiTree::new(&layout.root, crate::placement::UiScale::default());
        let controls = Controls::new(
            crate::text::TextEngine::new(Default::default(), |_| None).unwrap(),
            Default::default(),
        );
        (tree, controls)
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Left {
        Press,
        Hold,
        Release,
        /// Not held, nothing pressed or released.
        Up,
    }

    /// One frame of 0.2 s with the cursor at `x` and the left button as `left`; the pass reaches `button` unless
    /// `missed` (an earlier control acted). Returns the button's clicks, toggles and repeats.
    fn press_frame(
        (tree, controls): &mut (UiTree, Controls),
        button: NodeId,
        x: f64,
        left: Left,
        missed: bool,
    ) -> Vec<UiEvent> {
        let input = UiInput {
            cursor: Some(crate::input::CursorPosition { x, y: 10.0 }),
            left: crate::input::MouseButtonState {
                press: left == Left::Press,
                held: matches!(left, Left::Press | Left::Hold),
                release: left == Left::Release,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut events = Vec::new();
        controls.begin_frame(&input, 0.2);
        if !missed {
            controls.mouse(tree, button, &input, &mut events);
        }
        controls.tick(tree, 0.2, &mut events);
        events.retain(|event| {
            matches!(
                event,
                UiEvent::Click { .. } | UiEvent::Toggled { .. } | UiEvent::Repeat { .. }
            )
        });
        events
    }

    /// The image `id` draws: `ui/<id>_<role>.png`, by role, and whether it is checked.
    fn press_look((tree, controls): &mut (UiTree, Controls), id: &str) -> (u32, bool) {
        let assets = drawn_assets(controls, tree);
        let role = (0..3)
            .find(|role| assets.contains(&format!("ui/{id}_{role}.png")))
            .unwrap();
        let node = tree.find([id]).unwrap();
        let checked =
            matches!(&tree.node(node).unwrap().control, ControlState::Button(button) if button.checked());
        (role, checked)
    }

    // UIS-030 (Q-2502): leaving a pressed button ends the press: normal image, and a release outside is nothing; a
    // toggle keeps its state. Also when the pass missed the leave.
    #[test]
    fn uis_030_q2502_leaving_ends_the_press_and_a_release_outside_does_not_click() {
        const AWAY: f64 = 150.0;
        for (id, x) in [("push", 15.0), ("toggle", 55.0), ("repeat", 95.0)] {
            let mut ui = press_fixture();
            let button = ui.0.find([id]).unwrap();
            assert!(press_frame(&mut ui, button, x, Left::Press, false).is_empty());
            assert_eq!(press_look(&mut ui, id), (1, false), "{id}: pressed");
            assert!(press_frame(&mut ui, button, AWAY, Left::Hold, false).is_empty());
            assert_eq!(press_look(&mut ui, id), (0, false), "{id}: left");
            for _ in 0..4 {
                assert!(
                    press_frame(&mut ui, button, AWAY, Left::Hold, false).is_empty(),
                    "{id}: no repeat outside"
                );
            }
            assert!(
                press_frame(&mut ui, button, AWAY, Left::Release, false).is_empty(),
                "{id}"
            );
            assert_eq!(press_look(&mut ui, id), (0, false), "{id}: released outside");

            // The leave missed: the button still shows pressed, but a release outside does not click.
            assert!(press_frame(&mut ui, button, x, Left::Press, false).is_empty());
            assert!(press_frame(&mut ui, button, AWAY, Left::Hold, true).is_empty());
            assert_eq!(press_look(&mut ui, id), (1, false), "{id}: the leave was missed");
            assert!(
                press_frame(&mut ui, button, AWAY, Left::Release, false).is_empty(),
                "{id}"
            );
            // Not pressed; it keeps its hover until a pass sees the cursor cross out (Q-2041).
            assert_eq!(
                press_look(&mut ui, id),
                (2, false),
                "{id}: released after a missed leave"
            );
        }
    }

    // UIS-030 (Q-2502): back inside while still held, the button shows normal and a release does nothing until the
    // time held inside (not outside, restarting at each press) reaches `ui.repeat_delay` (0.5 s); then it is
    // pressed again, repeats, and a release inside clicks.
    #[test]
    fn uis_030_q2502_coming_back_held_presses_again_after_the_repeat_delay() {
        const AWAY: f64 = 150.0;
        for (id, x) in [("push", 15.0), ("toggle", 55.0), ("repeat", 95.0)] {
            let toggle = id == "toggle";
            let mut ui = press_fixture();
            let button = ui.0.find([id]).unwrap();
            // Held 0.2 s inside and 0.8 s outside, then released at once on coming back: nothing.
            press_frame(&mut ui, button, x, Left::Press, false);
            assert!(press_frame(&mut ui, button, x, Left::Hold, false).is_empty());
            for _ in 0..4 {
                press_frame(&mut ui, button, AWAY, Left::Hold, false);
            }
            assert!(
                press_frame(&mut ui, button, x, Left::Hold, false).is_empty(),
                "{id}: back"
            );
            assert_eq!(press_look(&mut ui, id), (0, false), "{id}: back, not pressed yet");
            assert!(
                press_frame(&mut ui, button, x, Left::Release, false).is_empty(),
                "{id}: released at once"
            );

            // A new press restarts the time: held 0.2 s inside, out, then back past the delay.
            press_frame(&mut ui, button, x, Left::Press, false);
            press_frame(&mut ui, button, x, Left::Hold, false);
            press_frame(&mut ui, button, AWAY, Left::Hold, false);
            assert!(
                press_frame(&mut ui, button, x, Left::Hold, false).is_empty(),
                "{id}: 0.4 s"
            );
            assert_eq!(press_look(&mut ui, id), (0, false), "{id}: 0.4 s");
            assert_eq!(
                press_frame(&mut ui, button, x, Left::Hold, false),
                [UiEvent::Repeat { node: button }],
                "{id}: 0.6 s"
            );
            assert_eq!(press_look(&mut ui, id), (1, false), "{id}: pressed again");
            assert_eq!(
                press_frame(&mut ui, button, x, Left::Hold, false),
                [UiEvent::Repeat { node: button }],
                "{id}: repeats"
            );
            let mut clicked = vec![UiEvent::Click { node: button }];
            if toggle {
                clicked.insert(
                    0,
                    UiEvent::Toggled {
                        node: button,
                        checked: true,
                    },
                );
            }
            assert_eq!(
                press_frame(&mut ui, button, x, Left::Release, false),
                clicked,
                "{id}"
            );
            assert_eq!(
                press_look(&mut ui, id),
                (if toggle { 1 } else { 2 }, toggle),
                "{id}: clicked"
            );
        }
    }

    /// A toggle `toggle` at [0, 0, 30, 20] with its normal, pressed, hover and disabled images.
    fn checked_fixture() -> ((UiTree, Controls), NodeId) {
        let ui = button_fixture(&[("toggle", 0, "toggle")], 4);
        let toggle = ui.0.find(["toggle"]).unwrap();
        (ui, toggle)
    }

    /// The role `toggle` of [`checked_fixture`] draws, its visual and whether it is checked.
    fn checked_look((tree, controls): &mut (UiTree, Controls)) -> (u32, ButtonVisual, bool) {
        let assets = drawn_assets(controls, tree);
        let role = (0..4)
            .find(|role| assets.contains(&format!("ui/toggle_{role}.png")))
            .unwrap();
        let node = tree.node(tree.find(["toggle"]).unwrap()).unwrap();
        let checked = matches!(&node.control, ControlState::Button(button) if button.checked());
        (role, node.button_visual, checked)
    }

    fn set_checked((tree, _): &mut (UiTree, Controls), id: NodeId, checked: bool) {
        tree.node_mut(id).unwrap().set_checked(checked);
    }

    /// Ticks the toggle with a click at `x` = 15 and leaves the cursor on it.
    fn tick_by_click(ui: &mut (UiTree, Controls), toggle: NodeId) {
        assert!(press_frame(ui, toggle, ON, Left::Press, false).is_empty());
        assert_eq!(
            press_frame(ui, toggle, ON, Left::Release, false),
            [
                UiEvent::Toggled {
                    node: toggle,
                    checked: true
                },
                UiEvent::Click { node: toggle },
            ]
        );
        assert_eq!(checked_look(ui), (1, ButtonVisual::Pressed, true));
    }

    const ON: f64 = 15.0;
    const OFF: f64 = 150.0;

    // UIS-030 (#219): a toggle the behaviour clears draws its normal image at once, not the pressed look a pass gave it
    // while it was checked; one the behaviour checks draws pressed at once.
    #[test]
    fn uis_030_219_a_toggle_cleared_by_code_draws_normal_and_one_checked_by_code_pressed() {
        let (mut ui, toggle) = checked_fixture();
        assert_eq!(checked_look(&mut ui), (0, ButtonVisual::Normal, false));
        set_checked(&mut ui, toggle, true);
        assert_eq!(
            checked_look(&mut ui),
            (1, ButtonVisual::Pressed, true),
            "checked by code"
        );
        set_checked(&mut ui, toggle, false);
        assert_eq!(
            checked_look(&mut ui),
            (0, ButtonVisual::Normal, false),
            "cleared by code"
        );

        // Ticked by a click, then the cursor leaves: the pass draws it pressed, as checked.
        tick_by_click(&mut ui, toggle);
        assert!(press_frame(&mut ui, toggle, OFF, Left::Up, false).is_empty());
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, true));
        set_checked(&mut ui, toggle, false);
        assert_eq!(
            checked_look(&mut ui),
            (0, ButtonVisual::Normal, false),
            "cleared by code"
        );
        press_frame(&mut ui, toggle, OFF, Left::Up, false);
        assert_eq!(
            checked_look(&mut ui),
            (0, ButtonVisual::Normal, false),
            "and it stays so"
        );
        set_checked(&mut ui, toggle, true);
        assert_eq!(
            checked_look(&mut ui),
            (1, ButtonVisual::Pressed, true),
            "checked by code"
        );
        // Setting the same state again changes nothing.
        set_checked(&mut ui, toggle, true);
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, true));
    }

    // UIS-030 (#219): cleared by code with the cursor on it, the toggle draws its hover image.
    #[test]
    fn uis_030_219_a_hovered_toggle_cleared_by_code_draws_hover() {
        let (mut ui, toggle) = checked_fixture();
        tick_by_click(&mut ui, toggle);
        assert!(press_frame(&mut ui, toggle, ON, Left::Up, false).is_empty());
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, true));
        set_checked(&mut ui, toggle, false);
        assert_eq!(checked_look(&mut ui), (2, ButtonVisual::Hover, false));
        press_frame(&mut ui, toggle, ON, Left::Up, false);
        assert_eq!(
            checked_look(&mut ui),
            (2, ButtonVisual::Hover, false),
            "the next pass agrees"
        );
        // Checked by code with the cursor on it: pressed.
        set_checked(&mut ui, toggle, true);
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, true));
    }

    // UIS-030 (#219, Q-2502): a press in progress keeps its rules: held down inside, the toggle cleared by code stays
    // pressed and a release inside flips it from the state the code set; held with the cursor away it shows normal.
    #[test]
    fn uis_030_219_a_held_toggle_cleared_by_code_keeps_the_press_rules() {
        let (mut ui, toggle) = checked_fixture();
        tick_by_click(&mut ui, toggle);
        assert!(press_frame(&mut ui, toggle, ON, Left::Press, false).is_empty());
        set_checked(&mut ui, toggle, false);
        assert_eq!(
            checked_look(&mut ui),
            (1, ButtonVisual::Pressed, false),
            "held down"
        );
        assert!(press_frame(&mut ui, toggle, ON, Left::Hold, false).is_empty());
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, false));
        assert_eq!(
            press_frame(&mut ui, toggle, ON, Left::Release, false),
            [
                UiEvent::Toggled {
                    node: toggle,
                    checked: true
                },
                UiEvent::Click { node: toggle },
            ],
            "the release flips the state the code set"
        );
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, true));

        // Held with the cursor away: not pressed, so cleared it draws its normal image; a release outside changes
        // nothing.
        assert!(press_frame(&mut ui, toggle, ON, Left::Press, false).is_empty());
        assert!(press_frame(&mut ui, toggle, OFF, Left::Hold, false).is_empty());
        assert_eq!(checked_look(&mut ui), (1, ButtonVisual::Pressed, true), "checked");
        set_checked(&mut ui, toggle, false);
        assert_eq!(
            checked_look(&mut ui),
            (0, ButtonVisual::Normal, false),
            "held away"
        );
        assert!(press_frame(&mut ui, toggle, OFF, Left::Release, false).is_empty());
        assert_eq!(checked_look(&mut ui), (0, ButtonVisual::Normal, false));
    }

    // UIS-030 (#219, Q-2474): a disabled look stays whatever the code sets; disabled by the flag, the toggle draws its
    // disabled image, and enabled again it draws its state's image, normal once cleared. A blinking look stays too.
    #[test]
    fn uis_030_219_a_disabled_toggle_stays_disabled_when_its_state_is_set_by_code() {
        let (mut ui, toggle) = checked_fixture();
        tick_by_click(&mut ui, toggle);
        press_frame(&mut ui, toggle, OFF, Left::Up, false);
        ui.0.node_mut(toggle).unwrap().button_visual = ButtonVisual::Disabled;
        for checked in [false, true, false] {
            set_checked(&mut ui, toggle, checked);
            assert_eq!(
                checked_look(&mut ui),
                (3, ButtonVisual::Disabled, checked),
                "{checked}"
            );
        }

        let (mut ui, toggle) = checked_fixture();
        tick_by_click(&mut ui, toggle);
        press_frame(&mut ui, toggle, OFF, Left::Up, false);
        ui.0.node_mut(toggle).unwrap().disabled = true;
        set_checked(&mut ui, toggle, false);
        assert_eq!(checked_look(&mut ui).0, 3, "disabled by the flag");
        ui.0.node_mut(toggle).unwrap().disabled = false;
        assert_eq!(
            checked_look(&mut ui),
            (0, ButtonVisual::Normal, false),
            "enabled again"
        );

        ui.0.node_mut(toggle).unwrap().button_visual = ButtonVisual::Blinking;
        set_checked(&mut ui, toggle, true);
        assert_eq!(checked_look(&mut ui).1, ButtonVisual::Blinking);
    }
}
