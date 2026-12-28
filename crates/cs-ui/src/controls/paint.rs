//! Draw traversal for authored layouts and composite controls.

use cs_formats::layout::{NodeKind, Rect};

use crate::{
    NodeId,
    draw::{UiQuad, UiTexture},
    text::{TextError, TextFrame},
    tree::{ButtonVisual, RuntimeDraw, UiTree},
};

use super::{
    ControlSettings, ControlState, StringLookup, blink_period, clip_quad, entry, image_role, list_geometry,
    list_scrollbar, resolve, slider_geometry, text, track_fitted,
};

/// Paint `id`'s subtree in drawing order (LAY-002), then the root's run-time draws (UIS-065). Returns the
/// draw-list length right after `mark`'s subtree was first painted, if it was.
pub(super) fn draw(
    (id, skip, mark): (NodeId, &[NodeId], Option<NodeId>),
    frame: &mut TextFrame<'_>,
    tree: &UiTree,
    strings: &mut StringLookup,
    settings: ControlSettings,
    focus: &entry::Focus,
) -> Result<Option<usize>, TextError> {
    let mut painter = Painter {
        tree,
        strings,
        settings,
        focus,
        skip,
        mark: mark.map(|mark| (mark, None)),
        track: None,
    };
    painter.node(frame, id)?;
    if tree.root() == Some(id) && tree.is_visible(id) {
        for draw in &tree.runtime_draws {
            match draw {
                RuntimeDraw::Icon { slot, asset, uv } => {
                    if let Some(node) = tree.node(*slot).filter(|_| tree.is_visible(*slot)) {
                        frame.draw_list().quads.push(UiQuad {
                            texture: UiTexture::MappedAsset {
                                id: asset.clone(),
                                angle: 0.0,
                            },
                            rect: node.rect.map(|value| value as f32),
                            uv: *uv,
                            colour: u32::MAX,
                            filter: tree.scale().filter(),
                        });
                    }
                }
                RuntimeDraw::Overlay(control) if *control != id && tree.is_visible(*control) => {
                    painter.node(frame, *control)?;
                }
                RuntimeDraw::Overlay(_) => {}
            }
        }
    }
    Ok(painter.mark.and_then(|(_, at)| at))
}

struct Painter<'a> {
    tree: &'a UiTree,
    skip: &'a [NodeId],
    /// A node whose place in the drawing order the host asks for, and that place once painted.
    mark: Option<(NodeId, Option<usize>)>,
    strings: &'a mut StringLookup,
    focus: &'a entry::Focus,
    settings: ControlSettings,
    /// The track image of the slider being painted and the slider's rectangle, where it is drawn (UIS-037, Q-2003).
    track: Option<(NodeId, Rect)>,
}

impl Painter<'_> {
    fn node(&mut self, frame: &mut TextFrame<'_>, id: NodeId) -> Result<(), TextError> {
        let tree = self.tree;
        let Some(node) = tree
            .node(id)
            .filter(|node| !node.hidden && !self.skip.contains(&id))
        else {
            return Ok(());
        };
        let children = node.children();
        let scale = tree.scale();
        match (&node.kind, &node.control) {
            (
                NodeKind::Image {
                    animated: true, fps, ..
                },
                ControlState::Image(state),
            ) => {
                let frames: Vec<_> = children
                    .iter()
                    .copied()
                    .filter(|&child| {
                        tree.node(child)
                            .is_some_and(|node| matches!(node.kind, NodeKind::Image { .. }))
                    })
                    .collect();
                if let Some(id) = frames.get(state.frame(frames.len(), *fps)).copied() {
                    self.node(frame, id)?;
                }
            }
            (NodeKind::Image { .. }, _) => {
                if let Some(mut quad) = tree.image_quad(id, 0xffff_ffff) {
                    if let Some((_, rect)) = self.track.filter(|&(track, _)| track == id) {
                        quad.rect = rect.map(|value| value as f32);
                    }
                    frame.draw_list().quads.push(quad);
                }
                self.children(frame, children)?;
            }
            (NodeKind::Button { .. }, ControlState::Button(state)) => {
                // UIS-030 (Q-2474): a disabled button draws its disabled image (role 3) when it has one, whichever
                // behaviour disabled it, and normal when it has none; enabled again it draws by its own state.
                let visual = if node.disabled {
                    ButtonVisual::Disabled
                } else {
                    node.button_visual
                };
                let role = state.role(visual, blink_period(self.settings));
                let selected = image_role(tree, id, role)
                    .filter(|&child| tree.node(child).is_some_and(|node| !node.hidden))
                    .or_else(|| image_role(tree, id, 0));
                for &child in children {
                    if child == selected.unwrap_or(id)
                        || !tree.node(child).is_some_and(|child| {
                            matches!(child.kind, NodeKind::Image { .. }) && child.role <= 3
                        })
                    {
                        self.node(frame, child)?;
                    }
                }
            }
            (NodeKind::Text(spec), ControlState::Text(state)) => {
                let value = node
                    .text
                    .clone()
                    .or_else(|| spec.text.as_ref().and_then(|value| resolve(value, self.strings)));
                if value.is_some() || state.spans.is_some() || state.rows.is_some() {
                    text::draw(
                        frame,
                        spec,
                        state,
                        value.as_deref().unwrap_or_default(),
                        node.rect,
                        scale,
                    )?;
                }
            }
            (NodeKind::Entry(_), ControlState::Entry(_)) => {
                let display = entry::text_child(tree, id);
                for &child in children {
                    if Some(child) != display {
                        self.node(frame, child)?;
                    }
                }
                entry::draw(frame, tree, id, self.focus, self.settings)?;
            }
            (NodeKind::List { font, row_colour }, ControlState::List(state)) => {
                if let Some(geometry) = list_geometry(tree, id, frame) {
                    state.draw(frame, font, *row_colour, scale.factor() as f32, geometry)?;
                    let bar = list_scrollbar(tree, id);
                    for &child in children {
                        if Some(child) != bar || state.needs_scroll(geometry) {
                            self.node(frame, child)?;
                        }
                    }
                }
            }
            (NodeKind::Progress { direction }, ControlState::Progress(state)) => {
                let fill = image_role(tree, id, 1);
                // UIS-036 (Q-2514): the trail (role 2) is drawn just under the fill, over the background, by its own
                // value from the control's whole rectangle; without a fill it keeps its authored place.
                let trail = image_role(tree, id, 2);
                for &child in children {
                    if Some(child) == trail && fill.is_some() {
                        continue;
                    }
                    if let Some(trail) = trail
                        && (Some(child) == fill || child == trail)
                    {
                        let before = frame.draw_list().quads.len();
                        self.node(frame, trail)?;
                        edit_tail(frame, before, |quad| {
                            state.apply_trail(*direction, node.rect, quad);
                            let [l, t, r, b] = quad.rect;
                            l < r && t < b
                        });
                        if child == trail {
                            continue;
                        }
                    }
                    let before = frame.draw_list().quads.len();
                    self.node(frame, child)?;
                    if Some(child) == fill {
                        edit_tail(frame, before, |quad| {
                            state.apply(*direction, quad);
                            let [l, t, r, b] = quad.rect;
                            l < r && t < b
                        });
                    }
                }
            }
            (NodeKind::Slider { .. }, ControlState::Slider(state)) => {
                let movement = slider_geometry(tree, id).and_then(|mut geometry| {
                    geometry.classic = self.settings.slider_classic_offset;
                    let [l, t, _, _] = geometry.thumb;
                    let [left, top, _, _] = state.thumb_rect(geometry);
                    Some((
                        image_role(tree, id, 1)?,
                        [(left as f32 - l as f32), (top as f32 - t as f32)],
                    ))
                });
                let track = track_fitted(tree, id)
                    .then(|| image_role(tree, id, 0))
                    .flatten()
                    .map(|track| (track, node.rect));
                let outer = std::mem::replace(&mut self.track, track);
                for &child in children {
                    let before = frame.draw_list().quads.len();
                    self.node(frame, child)?;
                    if let Some((thumb, [dx, dy])) = movement
                        && child == thumb
                    {
                        edit_tail(frame, before, |quad| {
                            let [l, t, r, b] = quad.rect;
                            quad.rect = [l + dx, t + dy, r + dx, b + dy];
                            true
                        });
                    }
                }
                self.track = outer;
            }
            (NodeKind::Tree, _) => {
                let clip = super::tree::clip(node.rect).map(|value| value as f32);
                let rows = super::tree::rows(tree, id, frame, self.strings);
                for row in rows {
                    for (button, offset) in row.buttons() {
                        let before = frame.draw_list().quads.len();
                        self.node(frame, button)?;
                        let [dx, dy] = offset.map(|value| value as f32);
                        edit_tail(frame, before, |quad| {
                            let [l, t, r, b] = quad.rect;
                            quad.rect = [l + dx, t + dy, r + dx, b + dy];
                            clip_quad(quad, clip)
                        });
                    }
                    let [x, y] = row.origin;
                    for (line_no, line) in row.lines.iter().enumerate() {
                        row.styled.draw(
                            frame,
                            line,
                            [x, y + line_no as f32 * row.advance],
                            row.shadow,
                            clip,
                        )?;
                    }
                }
                for &child in children {
                    if tree
                        .node(child)
                        .is_some_and(|node| matches!(node.kind, NodeKind::Button { .. }))
                    {
                        self.node(frame, child)?;
                    }
                }
            }
            _ => self.children(frame, children)?,
        }
        if let Some((mark, at @ None)) = &mut self.mark
            && *mark == id
        {
            *at = Some(frame.draw_list().quads.len());
        }
        Ok(())
    }

    fn children(&mut self, frame: &mut TextFrame<'_>, children: &[NodeId]) -> Result<(), TextError> {
        for &child in children {
            self.node(frame, child)?;
        }
        Ok(())
    }
}

/// Modify newly appended commands, compacting only this suffix of the draw list.
pub(super) fn edit_tail(
    frame: &mut TextFrame<'_>,
    start: usize,
    mut edit: impl FnMut(&mut crate::draw::UiQuad) -> bool,
) {
    let quads = &mut frame.draw_list().quads;
    let mut end = start;
    for index in start..quads.len() {
        if quads.get_mut(index).is_some_and(&mut edit) {
            quads.swap(end, index);
            end += 1;
        }
    }
    quads.truncate(end);
}
