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
    layout::{LayoutNode, NodeKind, TextValue},
    strings::StringId,
};

use crate::{
    NodeId, UiBehaviour, UiEvent, UiOverlay,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::UiInput,
    message_box::MessageBoxes,
    text::{TextEngine, TextError, TextMetrics},
    tree::{ButtonVisual, UiTree},
    windows::WindowManager,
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

type StringLookup = dyn FnMut(&StringId) -> Option<String>;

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
    dt: f64,
    capture: Option<NodeId>,
    entry_focus: entry::Focus,
    hovered: Option<NodeId>,
    drawing: bool,
    loop_phase: f64,
    text_lines: Option<Vec<DrawnTextLine>>,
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
            dt: 0.0,
            capture: None,
            entry_focus: entry::Focus::default(),
            hovered: None,
            drawing: false,
            loop_phase: 0.0,
            text_lines: None,
        }
    }

    /// Install the string lookup for layout text and tooltips (LAY-002, Q-1564). With strings loaded it gives
    /// STR-004's text, `[the.id]` for an ID that does not resolve; with none loaded at all it gives `None`, and the
    /// control shows nothing. The default lookup has no strings.
    pub fn set_strings(&mut self, lookup: impl FnMut(&StringId) -> Option<String> + 'static) {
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

    /// Measure host-managed text with the same font raster settings as layout controls.
    pub fn text_metrics(&mut self) -> &mut impl crate::text::TextMetrics {
        &mut self.text
    }

    /// Offset free-running UI loops by this fraction of their periods for REF-019.
    pub fn set_loop_phase(&mut self, fraction: f64) {
        self.loop_phase = if (0.0..1.0).contains(&fraction) {
            fraction
        } else {
            0.0
        };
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
            self.loop_phase,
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
        over: bool,
        events: &mut Vec<UiEvent>,
    ) -> bool {
        let Some(node) = tree.node_mut(id) else {
            return false;
        };
        let (NodeKind::Button { mode, .. }, ControlState::Button(state)) = (&node.kind, &mut node.control)
        else {
            return false;
        };
        if node.button_visual == ButtonVisual::Disabled {
            state.held = None;
            state.hovered = false;
            return false;
        }
        let over = over && self.hovered.is_none_or(|other| other == id);
        if over {
            self.hovered = Some(id);
        }
        let mouse = button::ButtonInput {
            id,
            mode: *mode,
            over,
            input,
            dt: self.dt,
            repeat_delay: seconds(self.settings.repeat_delay, 0.5),
            sounds: &node.sounds,
        };
        let used = state.mouse(mouse, events);
        if node.button_visual != ButtonVisual::Blinking {
            node.button_visual = match (state.held.is_some() || state.checked(), over) {
                (true, _) => ButtonVisual::Pressed,
                (false, true) => ButtonVisual::Hover,
                _ => ButtonVisual::Normal,
            };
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
            let used = self.mouse_button(tree, button, input, button_under == Some((row, button)), events);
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
                && rows.iter().any(|entry| entry.id == row && entry.expandable)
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
    fn begin_frame(&mut self, input: &UiInput, dt: f64) {
        self.input = input.pointer_only();
        self.dt = seconds(dt, 0.0);
        self.hovered = None;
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
        if node.disabled
            || parent
                .and_then(|id| tree.node(id))
                .is_some_and(|node| node.disabled)
        {
            cancel_capture(tree, id);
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
                let used = self.mouse_button(tree, id, input, over, events);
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
                    if !pointer_suspended && self.hovered != Some(id) {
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
    }

    fn draw_tree(&mut self, tree: &UiTree, list: &mut UiDrawList) {
        if let Err(error) = self.paint(tree, list) {
            tracing::warn!(%error, "UI control draw failed");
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

fn slider_geometry(tree: &UiTree, id: NodeId) -> Option<slider::Geometry> {
    let node = tree.node(id)?;
    let NodeKind::Slider { vertical } = node.kind else {
        return None;
    };
    let track = image_role(tree, id, 0)
        .and_then(|id| tree.node(id))
        .map_or(node.rect, |node| node.rect);
    let thumb = tree.node(image_role(tree, id, 1)?)?.rect;
    Some(slider::Geometry {
        track,
        thumb,
        vertical,
        classic: false,
    })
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

fn cancel_capture(tree: &mut UiTree, id: NodeId) {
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

pub(crate) fn reset_for_hide(state: &mut ControlState, visual: ButtonVisual) {
    match state {
        ControlState::Button(button) if visual == ButtonVisual::Blinking => {
            button.held = None;
            button.hovered = false;
        }
        ControlState::Button(button) => *button = button::Button::default(),
        ControlState::Slider(slider) => slider.drag = None,
        ControlState::Entry(entry) => entry.dragging = false,
        ControlState::Tree(tree) => tree.active_button = None,
        _ => {}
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
}
