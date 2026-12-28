//! Attach independent subtrees to a placed UI tree (UIS-028, SET-056).

use cs_formats::layout::{LayoutNode, NodeKind};

use crate::{
    NodeId, controls,
    placement::{LayoutScale, translate},
    tree::{ButtonVisual, UiNode, UiTree},
};

impl UiTree {
    /// Adds authored controls to a live parent, with coordinates relative to it.
    pub fn append_layout(&mut self, parent: NodeId, layout: &LayoutNode) -> Option<NodeId> {
        let [x, y, _, _] = self.authored_rect(parent)?;
        let id = self.add(layout, Some(parent), [x, y], false);
        self.node_mut(parent)?.children.push(id);
        self.move_subtree(id, parent, [layout.rect[0], layout.rect[1]]);
        Some(id)
    }

    /// Copies the template's authored geometry and content with fresh control state and node IDs.
    /// The copy is placed relative to its new parent and is visible even if the template was hidden.
    pub fn copy_subtree(&mut self, template: NodeId, parent: NodeId, position: [i32; 2]) -> Option<NodeId> {
        let offset = self.subtree_offset(template, parent, position)?;
        let copy = self.copy_node(template, parent, offset)?;
        self.node_mut(parent)?.children.push(copy);
        self.node_mut(copy)?.hidden = false;
        Some(copy)
    }

    /// Copies a template next to a sibling, keeping sibling draw and input order.
    pub fn copy_subtree_after(
        &mut self,
        template: NodeId,
        sibling: NodeId,
        position: [i32; 2],
    ) -> Option<NodeId> {
        let parent = self.node(sibling)?.parent()?;
        let index = self.node(parent)?.children.iter().position(|&id| id == sibling)?;
        let copy = self.copy_subtree(template, parent, position)?;
        let children = &mut self.node_mut(parent)?.children;
        children.pop();
        children.insert(index + 1, copy);
        Some(copy)
    }

    /// Copy a menu template with its original text rectangles (SET-052, HLP-015).
    pub fn copy_captioned_button_after(
        &mut self,
        template: NodeId,
        sibling: NodeId,
        position: [i32; 2],
        caption: &str,
    ) -> Option<NodeId> {
        let copy = self.copy_subtree_after(template, sibling, position)?;
        // Both tabs must still resolve the authored template while live copies are present.
        self.node_mut(copy)?.control_id.clear();
        let mut pending = vec![copy];
        while let Some(id) = pending.pop() {
            if let Some(node) = self.node_mut(id) {
                pending.extend_from_slice(node.children());
                if let NodeKind::Text(spec) = &mut node.kind {
                    spec.single_line = true;
                    node.text = Some(caption.to_owned());
                }
            }
        }
        Some(copy)
    }

    /// Removes a live subtree while keeping all other node identities valid.
    pub fn remove_subtree(&mut self, id: NodeId) {
        let Some(parent) = self.node(id).and_then(UiNode::parent) else {
            return;
        };
        if let Some(parent) = self.node_mut(parent) {
            parent.children.retain(|&child| child != id);
        }
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            if let Some(node) = self.nodes.remove(&id) {
                pending.extend(node.children);
            }
        }
        self.entry_focus = self.focused_entry();
    }

    /// Clears a tree control's topic rows while keeping its authored non-row controls.
    pub fn clear_tree_rows(&mut self, id: NodeId) {
        let Some(tree) = self.node_mut(id) else { return };
        let controls::ControlState::Tree(state) = &mut tree.control else {
            return;
        };
        *state = Default::default();
        let children = tree.children.clone();
        for child in children {
            if self
                .node(child)
                .is_some_and(|node| matches!(node.kind, cs_formats::layout::NodeKind::TreeNode))
            {
                self.remove_subtree(child);
            }
        }
    }

    fn copy_node(&mut self, template: NodeId, parent: NodeId, offset: Offset) -> Option<NodeId> {
        let id = self.next_id();
        let source = self.node(template)?;
        let count = source.children.len();
        let authored_rect = offset.authored(source.authored_rect);
        let authored_drag = source.authored_drag.map(|rect| offset.authored(rect));
        let authored_hit = source.authored_hit.map(|rect| offset.authored(rect));
        self.nodes.insert(
            id,
            UiNode {
                kind: source.kind.clone(),
                control_id: source.control_id.clone(),
                role: source.role,
                tooltip: source.tooltip.clone(),
                tooltip_colour: source.tooltip_colour,
                sounds: source.sounds.clone(),
                resident: source.resident,
                button_visual: ButtonVisual::Normal,
                control: controls::initial_state(&source.kind),
                hidden: source.hidden,
                disabled: false,
                ignores_input: false,
                pointer_children: source.pointer_children,
                right_click: false,
                click_on_press: false,
                rect: offset.place(authored_rect),
                drag: authored_drag.map(|rect| offset.place(rect)),
                hit: authored_hit.map(|rect| offset.place(rect)),
                text: None,
                children: Vec::with_capacity(count),
                parent: Some(parent),
                authored_rect,
                authored_drag,
                authored_hit,
                authored_font_size: source.authored_font_size,
                authored_image: source.authored_image.clone(),
                image_fraction: source.image_fraction,
            },
        );
        for index in 0..count {
            let index = if self.copy_reverses_children {
                count - 1 - index
            } else {
                index
            };
            let child = *self.node(template)?.children.get(index)?;
            let copy = self.copy_node(child, id, offset)?;
            self.node_mut(id)?.children.push(copy);
        }
        Some(id)
    }

    /// Moves a whole subtree to an authored position relative to its parent.
    pub fn move_subtree(&mut self, node: NodeId, parent: NodeId, position: [i32; 2]) {
        if self.node(node).is_some_and(|node| node.parent() == Some(parent))
            && let Some(offset) = self.subtree_offset(node, parent, position)
        {
            self.shift_subtree(node, offset);
        }
    }

    fn subtree_offset(&self, node: NodeId, parent: NodeId, [x, y]: [i32; 2]) -> Option<Offset> {
        let anchor = self.node(parent)?;
        let origin = self.node(node)?;
        let [px, py, _, _] = anchor.authored_rect;
        let [ox, oy, _, _] = origin.authored_rect;
        let [left, top, _, _] = anchor.rect;
        let scale = self.layout_scale;
        let [sx, sy, _, _] = scale.rect(anchor.authored_rect);
        Some(Offset {
            scale,
            authored: [
                px.saturating_add(x).saturating_sub(ox),
                py.saturating_add(y).saturating_sub(oy),
            ],
            placed: [left.saturating_sub(sx), top.saturating_sub(sy)],
        })
    }

    fn shift_subtree(&mut self, id: NodeId, offset: Offset) {
        let Some(node) = self.node_mut(id) else { return };
        node.authored_rect = offset.authored(node.authored_rect);
        node.authored_drag = node.authored_drag.map(|rect| offset.authored(rect));
        node.authored_hit = node.authored_hit.map(|rect| offset.authored(rect));
        node.rect = offset.place(node.authored_rect);
        node.drag = node.authored_drag.map(|rect| offset.place(rect));
        node.hit = node.authored_hit.map(|rect| offset.place(rect));
        let count = node.children.len();
        for index in 0..count {
            if let Some(child) = self.node(id).and_then(|node| node.children.get(index)).copied() {
                self.shift_subtree(child, offset);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Offset {
    scale: LayoutScale,
    authored: [i32; 2],
    placed: [i32; 2],
}

impl Offset {
    fn authored(self, rect: cs_formats::layout::Rect) -> cs_formats::layout::Rect {
        translate(rect, self.authored)
    }

    fn place(self, rect: cs_formats::layout::Rect) -> cs_formats::layout::Rect {
        translate(self.scale.rect(rect), self.placed)
    }
}
