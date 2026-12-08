//! Static and area controls (UIS-031).

use crate::{NodeId, UiEvent, input::UiInput, tree::UiNode};

pub(super) fn mouse(node: &UiNode, id: NodeId, input: &UiInput, events: &mut Vec<UiEvent>) -> bool {
    if !input.left.press || !input.cursor.is_some_and(|point| node.hit_test(point)) {
        return false;
    }
    if matches!(node.kind, cs_formats::layout::NodeKind::Static) {
        super::sound(&node.sounds.click, events);
    }
    events.push(UiEvent::Click { node: id });
    true
}
