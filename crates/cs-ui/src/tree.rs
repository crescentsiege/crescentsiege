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
    /// UIS-030 (Q-2474): the control ignores input and a button draws its disabled image (role 3) when it has one,
    /// whichever behaviour disabled it.
    pub disabled: bool,
    /// UIS-030 (Q-2474): the control takes no mouse input, as a disabled one does, but is not disabled and keeps its
    /// look. For a behaviour that only ignores presses for a while (an unanswered request) or leaves them to its
    /// window.
    pub ignores_input: bool,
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
    /// LAY-022 (Q-1942): an image's authored texture and texel `uv`, as its layout gives them.
    pub(crate) authored_image: Option<(Option<String>, [f32; 4])>,
    /// LAY-022 (Q-1942): after [`UiTree::set_image_texture`] put another texture in place of an authored one of known
    /// size, the authored `uv` as fractions of that texture, which the new one is drawn with.
    pub(crate) image_fraction: Option<[f32; 4]>,
}

impl UiNode {
    /// UIS-030A (Q-2528): sets a button's checked state with its look: checked draws pressed and cleared draws hover
    /// or normal at once, a held press, a disabled look and a blinking one kept (#219). Other nodes are left as they
    /// are.
    pub fn set_checked(&mut self, checked: bool) {
        controls::set_button_checked(self, checked);
    }

    /// The image's authored texture and texel `uv` (LAY-022); `None` for a node that is not an image.
    fn authored_picture(&self) -> Option<(Option<&str>, [f32; 4])> {
        match (&self.authored_image, &self.kind) {
            (Some((texture, uv)), _) => Some((texture.as_deref(), *uv)),
            (None, NodeKind::Image { texture, uv, .. }) => Some((texture.as_deref(), *uv)),
            (None, _) => None,
        }
    }

    /// The texture the image is authored with (LAY-022); `None` for none, or for a node that is not an image.
    #[must_use]
    pub fn authored_texture(&self) -> Option<&str> {
        self.authored_picture()?.0
    }

    /// LAY-022 (Q-1942): replaces the image's texture at run time (`None` clears it). Its `uv` keeps its fraction of
    /// the authored texture: the authored texel `uv` ÷ the authored texture's level-0 size, which `size_of` gives, so
    /// the same part of the new picture fills the rect whatever its size. An image authored without a texture, or
    /// whose authored texture's size is unknown, uses `uv` as texels of the new one, as does the authored texture
    /// put back; but an image authored without a texture whose four `uv` values all lie in 0 … 1 uses them as
    /// fractions of the new one (Q-2302). Nothing happens to a node that is not an image.
    pub fn set_image_texture(
        &mut self,
        texture: Option<String>,
        size_of: impl FnOnce(&str) -> Option<[u32; 2]>,
    ) {
        let Some((authored, authored_uv)) = self.authored_picture() else {
            return;
        };
        let fraction = texture
            .as_deref()
            .and_then(|new| kept_fraction(authored, authored_uv, new, size_of));
        if let NodeKind::Image {
            texture: current, uv, ..
        } = &mut self.kind
        {
            *uv = authored_uv;
            *current = texture;
        }
        self.image_fraction = fraction;
    }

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
        let authored_image = match &kind {
            NodeKind::Image { texture, uv, .. } => Some((texture.clone(), *uv)),
            _ => None,
        };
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
            ignores_input: false,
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
            authored_image,
            image_fraction: None,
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

    /// The `design_size` of the layout the tree was built from.
    #[must_use]
    pub fn design_size(&self) -> Option<[u32; 2]> {
        self.design_size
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

    /// Hides a control or group and clears any entry focus inside it. Hiding a shown control sets every push button
    /// inside it, at any depth, back to normal (UIS-030, Q-2088); the hidden control's own state is not part of that
    /// rule, so a button hidden itself keeps it.
    pub fn set_hidden(&mut self, id: NodeId, hidden: bool) {
        let Some(node) = self.node_mut(id) else {
            self.entry_focus = self.focused_entry();
            return;
        };
        let hides = hidden && !node.hidden;
        node.hidden = hidden;
        if hides {
            let mut pending = node.children.clone();
            while let Some(child) = pending.pop() {
                if let Some(node) = self.nodes.get_mut(&child) {
                    pending.extend_from_slice(&node.children);
                    controls::reset_button_for_hide(node);
                }
            }
        }
        self.entry_focus = self.focused_entry();
    }

    /// Sets one push button back to normal by UIS-030's hide rule: hover and press cleared, `checked`, disabled and
    /// blinking kept (Q-2092). For a button a behaviour resets itself, such as a row button template with no group
    /// around it on NQP-028's page turn. Other nodes are left as they are.
    pub fn reset_button(&mut self, id: NodeId) {
        if let Some(node) = self.nodes.get_mut(&id) {
            controls::reset_button_for_hide(node);
        }
    }

    /// A hidden window's nodes: every push button back to normal (UIS-030, Q-2088) and any drag dropped.
    pub(crate) fn reset_for_hide(&mut self) {
        self.pointer_suspended = false;
        self.focus_entry(None);
        for node in self.nodes.values_mut() {
            controls::reset_for_hide(node);
        }
    }

    /// Draws a plain image using its placed geometry (LAY-022, LAY-051). An image whose texture behaviour replaced
    /// draws the new texture with its authored `uv` as fractions of the authored texture (Q-1942).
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
        let (texture, uv) = match node.image_fraction {
            Some(fraction) => (
                UiTexture::MappedAsset {
                    id: texture.clone(),
                    angle: 0.0,
                },
                fraction,
            ),
            None => (UiTexture::Asset(texture.clone()), *uv),
        };
        Some(UiQuad {
            texture,
            rect: node.rect.map(|value| value as f32),
            uv,
            colour,
            filter: self.layout_scale.filter(),
        })
    }

    /// Draws the image `id` with `texture` in place of its own (LAY-022, Q-1942): its authored `uv` keeps its
    /// fraction of the authored texture, whose level-0 size `size_of` gives, as [`UiNode::set_image_texture`] keeps it.
    #[must_use]
    pub fn image_quad_as(
        &self,
        id: NodeId,
        texture: &str,
        colour: u32,
        size_of: impl FnOnce(&str) -> Option<[u32; 2]>,
    ) -> Option<UiQuad> {
        let node = self.node(id)?;
        let (authored, uv) = node.authored_picture()?;
        let texture = texture.to_owned();
        let (texture, uv) = match kept_fraction(authored, uv, &texture, size_of) {
            Some(fraction) => (
                UiTexture::MappedAsset {
                    id: texture,
                    angle: 0.0,
                },
                fraction,
            ),
            None => (UiTexture::Asset(texture), uv),
        };
        Some(UiQuad {
            texture,
            rect: node.rect.map(|value| value as f32),
            uv,
            colour,
            filter: self.layout_scale.filter(),
        })
    }
}

/// LAY-022 (Q-1942): the authored texel `uv` as fractions of the authored texture, for drawing `new` in its place;
/// `None` when there is no authored texture, it is `new` itself, or its level-0 size is unknown or empty, and `uv`
/// then counts texels of `new`. An image authored without a texture whose four `uv` values all lie in 0 … 1 has them
/// as fractions of `new` instead (Q-2302).
fn kept_fraction(
    authored: Option<&str>,
    uv: [f32; 4],
    new: &str,
    size_of: impl FnOnce(&str) -> Option<[u32; 2]>,
) -> Option<[f32; 4]> {
    let Some(authored) = authored else {
        return uv.iter().all(|value| (0.0..=1.0).contains(value)).then_some(uv);
    };
    if authored == new {
        return None;
    }
    let [width, height] = size_of(authored).filter(|&[width, height]| width > 0 && height > 0)?;
    let [width, height] = [width as f32, height as f32];
    let [u0, v0, u1, v1] = uv;
    Some([u0 / width, v0 / height, u1 / width, v1 / height])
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

    /// A window with an image `img`, authored with `image` (its texture and uv lines).
    fn lay022_tree(image: &str) -> (UiTree, NodeId) {
        let layout = layout::read(
            format!(
                "format=1\ndesign_size=[800,600]\n[root]\nkind='window'\nrect=[0,0,200,200]\n\
                 [[root.children]]\nkind='image'\nid='img'\nrect=[10,10,138,138]\n{image}"
            )
            .as_bytes(),
        )
        .unwrap();
        let tree = UiTree::new(&layout.root, UiScale::default());
        let id = tree.find(["img"]).unwrap();
        (tree, id)
    }

    fn lay022_sizes(id: &str) -> Option<[u32; 2]> {
        match id {
            "ui/authored.ktx2" => Some([256, 128]),
            "ui/small.ktx2" => Some([64, 32]),
            "ui/large.ktx2" => Some([1024, 512]),
            _ => None,
        }
    }

    /// The quad's uv in texels of a texture of `size`, as the renderer samples it.
    fn lay022_texels(quad: &UiQuad, [width, height]: [u32; 2]) -> [f32; 4] {
        let [u0, v0, u1, v1] = quad.uv;
        match quad.texture {
            UiTexture::MappedAsset { angle, .. } => {
                assert_eq!(angle, 0.0);
                let [width, height] = [width as f32, height as f32];
                [u0 * width, v0 * height, u1 * width, v1 * height]
            }
            UiTexture::Asset(_) => quad.uv,
            _ => panic!("not a texture quad: {quad:?}"),
        }
    }

    #[test]
    fn q1942_lay022_swap_to_a_smaller_or_larger_texture_keeps_the_normalised_rectangle() {
        let (mut tree, id) = lay022_tree("texture='ui/authored.ktx2'\nuv=[64,32,192,96]");
        for (asset, size) in [("ui/small.ktx2", [64, 32]), ("ui/large.ktx2", [1024, 512])] {
            tree.node_mut(id)
                .unwrap()
                .set_image_texture(Some(asset.into()), lay022_sizes);
            let quad = tree.image_quad(id, u32::MAX).unwrap();
            assert_eq!(quad.texture.asset_id(), Some(asset));
            // The same quarter-to-three-quarters part of the picture, in the new texture's texels.
            let [width, height] = size.map(|side| side as f32);
            assert_eq!(
                lay022_texels(&quad, size),
                [0.25 * width, 0.25 * height, 0.75 * width, 0.75 * height],
                "{asset}"
            );
        }
        // Drawing another texture in its place follows the same rule, and the authored texture put back counts texels.
        let quad = tree
            .image_quad_as(id, "ui/small.ktx2", u32::MAX, lay022_sizes)
            .unwrap();
        assert_eq!(lay022_texels(&quad, [64, 32]), [16.0, 8.0, 48.0, 24.0]);
        tree.node_mut(id)
            .unwrap()
            .set_image_texture(Some("ui/authored.ktx2".into()), lay022_sizes);
        let quad = tree.image_quad(id, u32::MAX).unwrap();
        assert_eq!(
            (quad.texture, quad.uv),
            (
                UiTexture::Asset("ui/authored.ktx2".into()),
                [64.0, 32.0, 192.0, 96.0]
            )
        );
    }

    #[test]
    fn q1942_lay022_image_authored_without_a_texture_uses_texels_of_the_new_one() {
        let (mut tree, id) = lay022_tree("uv=[0,0,32,16]");
        for asset in ["ui/small.ktx2", "ui/large.ktx2"] {
            tree.node_mut(id)
                .unwrap()
                .set_image_texture(Some(asset.into()), lay022_sizes);
            let quad = tree.image_quad(id, u32::MAX).unwrap();
            assert_eq!(
                (quad.texture, quad.uv),
                (UiTexture::Asset(asset.into()), [0.0, 0.0, 32.0, 16.0])
            );
        }
        tree.node_mut(id).unwrap().set_image_texture(None, lay022_sizes);
        assert_eq!(tree.image_quad(id, u32::MAX), None);
    }

    #[test]
    fn q2302_lay022_image_authored_without_a_texture_takes_a_uv_within_0_to_1_as_fractions_of_the_new_one() {
        // Every value in 0 … 1, the bounds included: fractions of whichever texture is swapped in.
        for uv in [[0.25, 0.5, 0.75, 1.0], [0.0, 0.0, 1.0, 1.0], [0.0; 4]] {
            let [u0, v0, u1, v1] = uv;
            let (mut tree, id) = lay022_tree(&format!("uv=[{u0},{v0},{u1},{v1}]"));
            for (asset, size) in [("ui/small.ktx2", [64, 32]), ("ui/large.ktx2", [1024, 512])] {
                tree.node_mut(id)
                    .unwrap()
                    .set_image_texture(Some(asset.into()), lay022_sizes);
                let quad = tree.image_quad(id, u32::MAX).unwrap();
                assert_eq!(quad.texture.asset_id(), Some(asset));
                let [width, height] = size.map(|side| side as f32);
                assert_eq!(
                    lay022_texels(&quad, size),
                    [u0 * width, v0 * height, u1 * width, v1 * height],
                    "{uv:?} on {asset}"
                );
                let quad = tree.image_quad_as(id, asset, u32::MAX, lay022_sizes).unwrap();
                assert_eq!(
                    lay022_texels(&quad, size),
                    [u0 * width, v0 * height, u1 * width, v1 * height]
                );
            }
        }
        // One value above 1 makes the whole `uv` texels of the new texture (Q-1942).
        let (mut tree, id) = lay022_tree("uv=[0,0,1.5,1]");
        tree.node_mut(id)
            .unwrap()
            .set_image_texture(Some("ui/small.ktx2".into()), lay022_sizes);
        let quad = tree.image_quad(id, u32::MAX).unwrap();
        assert_eq!(
            (quad.texture, quad.uv),
            (UiTexture::Asset("ui/small.ktx2".into()), [0.0, 0.0, 1.5, 1.0])
        );
        let quad = tree
            .image_quad_as(id, "ui/large.ktx2", u32::MAX, lay022_sizes)
            .unwrap();
        assert_eq!(
            (quad.texture, quad.uv),
            (UiTexture::Asset("ui/large.ktx2".into()), [0.0, 0.0, 1.5, 1.0])
        );
    }
}
