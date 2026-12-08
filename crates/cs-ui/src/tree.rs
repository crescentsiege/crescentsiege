//! Runtime UI trees (LAY-002, LAY-021, LAY-030, UIS-024, UIS-027).

use std::{
    collections::{BTreeMap, HashSet},
    sync::atomic::{AtomicU64, Ordering},
};

use cs_formats::layout::{Font, LayoutNode, NodeKind, NodeSounds, Rect, Residency, TextValue};

use crate::{
    controls::{self, ControlState},
    draw::{UiQuad, UiTexture},
    input::CursorPosition,
    placement::{LayoutScale, UiScale, contains, contains_exclusive, translate},
};

static NEXT_NODE: AtomicU64 = AtomicU64::new(0);

/// An identity for a live UI node (LAY-002, LAY-030, UIS-027).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u64);

/// Visual state shared with the button control. A window close keeps blinking buttons blinking.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ButtonVisual {
    #[default]
    Normal,
    Pressed,
    Hover,
    Disabled,
    Blinking,
}

/// One draw in a window's post-layout pass (UIS-065).
#[derive(Debug)]
pub enum RuntimeDraw {
    /// An item or skill icon stretched to the slot's rectangle. `uv` is the texel area the behaviour
    /// samples (`iwn.icon_uv` or `skills.icon_uv`, fractions of the texture), never implied (Q-1565).
    Icon {
        slot: NodeId,
        asset: String,
        uv: [f32; 4],
    },
    Overlay(NodeId),
}

#[derive(Debug)]
pub struct UiNode {
    pub kind: NodeKind,
    pub control_id: String,
    pub role: u32,
    pub tooltip: Option<TextValue>,
    pub tooltip_colour: Option<u32>,
    pub sounds: NodeSounds,
    pub resident: Residency,
    pub button_visual: ButtonVisual,
    pub control: ControlState,
    pub hidden: bool,
    pub disabled: bool,
    /// Exposes a group control's children to pointer routing and tooltips.
    pub pointer_children: bool,
    pub right_click: bool,
    pub click_on_press: bool,
    /// Placed rectangle in physical pixels.
    pub rect: Rect,
    /// Placed drag area in physical pixels.
    pub drag: Option<Rect>,
    /// Placed button hit rectangle. Other controls use their ordinary rectangle.
    pub hit: Option<Rect>,
    /// Text assigned to this instance by its behaviour.
    pub text: Option<String>,
    pub(crate) children: Vec<NodeId>,
    pub(crate) parent: Option<NodeId>,
    pub(crate) authored_rect: Rect,
    pub(crate) authored_drag: Option<Rect>,
    pub(crate) authored_hit: Option<Rect>,
    pub(crate) authored_font_size: Option<f32>,
}

impl UiNode {
    fn scale_font(&mut self, scale: LayoutScale) {
        if let Some(size) = self.authored_font_size
            && let Some(font) = node_font(&mut self.kind)
        {
            font.size = scale.font_size(size);
        }
    }

    #[must_use]
    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    #[must_use]
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    /// Tests the placed hit area using the edge rules for this control.
    #[must_use]
    pub fn hit_test(&self, point: CursorPosition) -> bool {
        let rect = self.hit.unwrap_or(self.rect);
        if matches!(self.kind, NodeKind::Button { .. })
            || (matches!(self.kind, NodeKind::Image { .. }) && (self.click_on_press || self.right_click))
        {
            self.icon_hit_test(point)
        } else {
            contains(rect, point)
        }
    }
    /// Tests an item or skill icon even when its click area is authored as a plain area control.
    #[must_use]
    pub fn icon_hit_test(&self, point: CursorPosition) -> bool {
        contains_exclusive(self.hit.unwrap_or(self.rect), point)
    }
}

fn node_font(kind: &mut NodeKind) -> Option<&mut Font> {
    match kind {
        NodeKind::Text(text) => Some(&mut text.font),
        NodeKind::Entry(entry) => Some(&mut entry.text.font),
        NodeKind::List { font, .. } => Some(font),
        _ => None,
    }
}

/// One live layout instance. Nodes are in drawing order and have distinct identities across copies.
#[derive(Debug)]
pub struct UiTree {
    pub(crate) base: NodeId,
    pub(crate) nodes: BTreeMap<NodeId, UiNode>,
    next_node: u64,
    pub(crate) layout_scale: LayoutScale,
    pub(crate) design_size: Option<[u32; 2]>,
    pub(crate) nation: Option<u32>,
    pub(crate) entry_focus: Option<NodeId>,
    pub(crate) pointer_suspended: bool,
    pub(crate) copy_reverses_children: bool,
    pub(crate) runtime_draws: Vec<RuntimeDraw>,
    capture: Option<Rect>,
}

impl UiTree {
    #[must_use]
    pub fn new(root: &LayoutNode, scale: UiScale) -> Self {
        let mut tree = Self::empty(scale);
        tree.add(root, None, [0, 0], false);
        tree
    }

    #[must_use]
    pub fn empty(scale: UiScale) -> Self {
        // Reserve a range for each tree, including controls created during its lifetime.
        let base = NodeId(NEXT_NODE.fetch_add(1, Ordering::Relaxed) << 32);
        Self {
            base,
            nodes: BTreeMap::new(),
            next_node: base.0,
            layout_scale: LayoutScale::Uniform(scale),
            design_size: None,
            nation: None,
            entry_focus: None,
            pointer_suspended: false,
            copy_reverses_children: false,
            runtime_draws: Vec::new(),
            capture: None,
        }
    }

    /// Replace the window's icons and overlays in their drawing order.
    pub fn set_runtime_draws(&mut self, draws: Vec<RuntimeDraw>) {
        self.runtime_draws = draws;
    }

    /// The nation selected by the window manager for this tree.
    #[must_use]
    pub fn nation(&self) -> Option<u32> {
        self.nation
    }

    pub(crate) fn add(
        &mut self,
        node: &LayoutNode,
        parent: Option<NodeId>,
        offset: [i32; 2],
        reverse_children: bool,
    ) -> NodeId {
        let id = self.next_id();
        let authored_rect = translate(node.rect, offset);
        let authored_drag = node.drag.map(|rect| translate(rect, offset));
        let authored_hit = node.button_hit_rect().map(|rect| translate(rect, offset));
        let mut kind = node.kind.clone();
        let authored_font_size = node_font(&mut kind).map(|font| font.size);
        let mut live = UiNode {
            kind,
            control_id: node.id.clone(),
            role: node.role,
            tooltip: node.tooltip.clone(),
            tooltip_colour: None,
            sounds: node.sounds.clone(),
            resident: node.resident,
            button_visual: ButtonVisual::Normal,
            control: controls::dispatch(node),
            hidden: node.hidden,
            disabled: false,
            pointer_children: false,
            right_click: false,
            click_on_press: false,
            rect: self.layout_scale.rect(authored_rect),
            drag: authored_drag.map(|rect| self.layout_scale.rect(rect)),
            hit: authored_hit.map(|rect| self.layout_scale.rect(rect)),
            text: None,
            children: Vec::new(),
            parent,
            authored_rect,
            authored_drag,
            authored_hit,
            authored_font_size,
        };
        if self.layout_scale.scales_fonts() {
            live.scale_font(self.layout_scale);
        }
        self.nodes.insert(id, live);
        let [x, y, _, _] = authored_rect;
        let mut children = node.children.iter();
        let children = std::iter::from_fn(|| {
            if reverse_children {
                children.next_back()
            } else {
                children.next()
            }
        })
        .map(|child| self.add(child, Some(id), [x, y], reverse_children))
        .collect();
        if let Some(node) = self.node_mut(id) {
            node.children = children;
        }
        id
    }

    #[must_use]
    pub fn root(&self) -> Option<NodeId> {
        self.nodes.contains_key(&self.base).then_some(self.base)
    }

    pub(crate) fn next_id(&mut self) -> NodeId {
        let id = NodeId(self.next_node);
        self.next_node += 1;
        id
    }

    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&UiNode> {
        self.nodes.get(&id)
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut UiNode> {
        self.nodes.get_mut(&id)
    }

    /// Resolves direct-child IDs in order. Missing paths leave features inert.
    #[must_use]
    pub fn find(&self, ids: impl IntoIterator<Item = impl AsRef<str>>) -> Option<NodeId> {
        self.find_from(self.root()?, ids)
    }

    pub fn find_from(&self, root: NodeId, ids: impl IntoIterator<Item = impl AsRef<str>>) -> Option<NodeId> {
        ids.into_iter().try_fold(root, |parent, id| {
            let id = id.as_ref();
            let lowercase = (!id.is_ascii()).then(|| id.to_lowercase());
            let key = lowercase.as_deref().unwrap_or(id);
            self.node(parent)?.children.iter().rev().copied().find(|child| {
                self.node(*child).is_some_and(|node| {
                    let child = &node.control_id;
                    if child.is_ascii() {
                        child.eq_ignore_ascii_case(key)
                    } else {
                        child.to_lowercase().eq_ignore_ascii_case(key)
                    }
                })
            })
        })
    }

    /// Pass this factor alongside authored font sizes to the STR-025 text engine.
    #[must_use]
    pub fn scale(&self) -> UiScale {
        self.layout_scale.ui_scale()
    }

    /// The scaled authored rectangle relative to the authored root origin.
    pub fn layout_rect(&self, id: NodeId) -> Option<Rect> {
        let [x, y, _, _] = self.authored_root(self.layout_scale)?;
        Some(translate(
            self.layout_scale.rect(self.node(id)?.authored_rect),
            [x.saturating_neg(), y.saturating_neg()],
        ))
    }

    pub fn set_capture(&mut self, rect: Option<Rect>) {
        self.capture = rect;
    }

    #[must_use]
    pub fn hit_root(&self, point: CursorPosition) -> bool {
        self.capture
            .or_else(|| self.root().and_then(|root| self.node(root)).map(|node| node.rect))
            .is_some_and(|rect| contains(rect, point))
    }

    pub(crate) fn authored_rect(&self, id: NodeId) -> Option<Rect> {
        self.node(id).map(|node| node.authored_rect)
    }

    pub(crate) fn authored_root(&self, scale: LayoutScale) -> Option<Rect> {
        self.node(self.base).map(|node| scale.rect(node.authored_rect))
    }

    pub(crate) fn place(&mut self, rect: Rect, scale: LayoutScale) {
        let update_fonts = scale.scales_fonts() || self.layout_scale.scales_fonts();
        self.layout_scale = scale;
        let Some(root) = self.authored_root(scale) else {
            return;
        };
        let [left, top, _, _] = rect;
        let [x, y, _, _] = root;
        let offset = [left.saturating_sub(x), top.saturating_sub(y)];
        for node in self.nodes.values_mut() {
            node.rect = translate(scale.rect(node.authored_rect), offset);
            node.drag = node.authored_drag.map(|rect| translate(scale.rect(rect), offset));
            node.hit = node.authored_hit.map(|rect| translate(scale.rect(rect), offset));
            if update_fonts {
                node.scale_font(scale);
            }
        }
        if let Some(node) = self.node_mut(self.base) {
            node.rect = rect;
        }
    }

    pub(crate) fn translate(&mut self, [x, y]: [i32; 2]) {
        for node in self.nodes.values_mut() {
            node.rect = translate(node.rect, [x, y]);
            node.drag = node.drag.map(|rect| translate(rect, [x, y]));
            node.hit = node.hit.map(|rect| translate(rect, [x, y]));
        }
    }

    #[must_use]
    pub fn is_visible(&self, id: NodeId) -> bool {
        let mut current = Some(id);
        while let Some(id) = current {
            let Some(node) = self.node(id) else {
                return false;
            };
            if node.hidden {
                return false;
            }
            current = node.parent;
        }
        true
    }

    pub(crate) fn nodes(&self) -> impl DoubleEndedIterator<Item = (NodeId, &UiNode)> {
        self.nodes.iter().map(|(&id, node)| (id, node))
    }

    pub fn visible_nodes(&self) -> impl DoubleEndedIterator<Item = (NodeId, &UiNode)> {
        self.nodes().filter(|(id, _)| self.is_visible(*id))
    }

    /// Child IDs in pointer-routing order. The caller can change visibility as it dispatches.
    pub(crate) fn child_ids_front_to_back(&self) -> impl Iterator<Item = NodeId> + use<> {
        let mut ordered = Vec::new();
        let mut pending = self
            .node(self.base)
            .map_or_else(Vec::new, |root| root.children.iter().rev().copied().collect());
        while let Some(id) = pending.pop() {
            if let Some(node) = self.node(id) {
                ordered.push(id);
                pending.extend(node.children.iter().rev().copied());
            }
        }
        ordered.into_iter().rev()
    }

    pub fn focus_entry(&mut self, entry: Option<NodeId>) {
        self.entry_focus = entry.filter(|&id| {
            self.is_visible(id)
                && self
                    .node(id)
                    .is_some_and(|node| !node.disabled && matches!(node.kind, NodeKind::Entry(_)))
        });
    }

    /// Set the text and caret colour of an entry, including its styled text child.
    pub fn set_entry_colour(&mut self, id: NodeId, colour: u32) {
        let child = controls::entry::text_child(self, id);
        if let Some(node) = self.node_mut(id)
            && let NodeKind::Entry(spec) = &mut node.kind
        {
            spec.text.colour = colour;
        }
        if let Some(node) = child.and_then(|id| self.node_mut(id))
            && let NodeKind::Text(spec) = &mut node.kind
        {
            spec.colour = colour;
        }
    }

    #[must_use]
    pub fn focused_entry(&self) -> Option<NodeId> {
        self.entry_focus
            .filter(|&id| self.is_visible(id) && self.node(id).is_some_and(|node| !node.disabled))
    }

    /// Hides a control or group and clears any entry focus inside it.
    pub fn set_hidden(&mut self, id: NodeId, hidden: bool) {
        if let Some(node) = self.node_mut(id) {
            node.hidden = hidden;
        }
        self.entry_focus = self.focused_entry();
    }

    pub(crate) fn reset_for_hide(&mut self) {
        self.pointer_suspended = false;
        self.focus_entry(None);
        for node in self.nodes.values_mut() {
            controls::reset_for_hide(&mut node.control, node.button_visual);
            if node.button_visual != ButtonVisual::Blinking {
                node.button_visual = ButtonVisual::Normal;
            }
        }
    }

    /// Draws a plain image using its placed geometry (LAY-022, LAY-051).
    #[must_use]
    pub fn image_quad(&self, id: NodeId, colour: u32) -> Option<UiQuad> {
        let node = self.node(id)?;
        let NodeKind::Image {
            texture: Some(texture),
            uv,
            ..
        } = &node.kind
        else {
            return None;
        };
        Some(UiQuad {
            texture: UiTexture::Asset(texture.clone()),
            rect: node.rect.map(|value| value as f32),
            uv: *uv,
            colour,
            filter: self.layout_scale.filter(),
        })
    }
}

/// The application supplies the diagnostic sink. Sharing the tracker across instances logs a
/// missing control once per layout asset (LAY-030).
#[derive(Debug, Default)]
pub struct MissingControls {
    warned: HashSet<String>,
}

impl MissingControls {
    pub fn find(
        &mut self,
        tree: &UiTree,
        layout_asset: &str,
        path: &str,
        warn: impl FnMut(&str, &str),
    ) -> Option<NodeId> {
        if path.is_empty() {
            return None;
        }
        self.find_from(tree, tree.root()?, layout_asset, path, warn)
    }

    pub fn find_from(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        layout_asset: &str,
        path: &str,
        mut warn: impl FnMut(&str, &str),
    ) -> Option<NodeId> {
        let node = tree.find_from(root, path.split('/'));
        if node.is_none() && !self.warned.contains(layout_asset) {
            self.warned.insert(layout_asset.to_owned());
            warn(layout_asset, path);
        }
        node
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::layout::{self, registry};

    use super::*;
    use crate::{controls::Controls, draw::UiDrawList, text::TextEngine, windows::WindowManager};

    #[test]
    fn t_lay_040_nation_switch_replaces_the_tree_and_its_runtime_draws() {
        let registry =
            registry::read(b"[panel]\nplace='file'\nlayout={1='ui/one.cslayout',2='ui/two.cslayout'}")
                .unwrap();
        let mut windows = WindowManager::new(registry, [800, 600], UiScale::default()).unwrap();
        for (asset, child) in [("ui/one.cslayout", "first"), ("ui/two.cslayout", "second")] {
            let layout = layout::read(
                format!(
                    "format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,80,80]\n\
                     [[root.children]]\nkind='image'\nid='{child}'\nrect=[0,0,40,40]\ntexture='ui/frame.png'"
                )
                .as_bytes(),
            )
            .unwrap();
            windows.insert_layout(
                asset.into(),
                layout::read(layout::write(&layout).unwrap().as_bytes()).unwrap(),
            );
        }
        let id = windows.create("panel", 1).unwrap();
        let mut controls = Controls::new(
            TextEngine::new(Default::default(), |_| None).unwrap(),
            Default::default(),
        );
        let mut verify = |tree: &UiTree, expected: &[&str]| {
            let mut draws = UiDrawList::default();
            controls.draw_layout(tree, &mut draws).unwrap();
            assert!(
                draws
                    .quads
                    .iter()
                    .filter_map(|quad| quad.texture.asset_id())
                    .eq(expected.iter().copied())
            );
        };

        for (nation, child) in [(1, "first"), (2, "second")] {
            windows.set_nation(id, nation);
            let tree = &mut windows.window_mut(id).unwrap().tree;
            assert_eq!(tree.nation(), Some(nation));
            verify(tree, &["ui/frame.png"]);
            let slot = tree.find_from(tree.root().unwrap(), [child]).unwrap();
            tree.set_runtime_draws(vec![
                RuntimeDraw::Icon {
                    slot,
                    asset: "ui/icon.png".into(),
                    uv: [0.0, 0.0, 1.0, 1.0],
                },
                RuntimeDraw::Overlay(slot),
            ]);
            verify(tree, &["ui/frame.png", "ui/icon.png", "ui/frame.png"]);
        }
        assert_eq!(windows.named_window("panel"), Some(id));
    }
}
