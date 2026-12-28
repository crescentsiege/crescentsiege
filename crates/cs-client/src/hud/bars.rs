//! HUD-010, HUD-020 and HUD-032 progress controls.

use cs_formats::layout::NodeKind;
use cs_ui::{NodeId, controls::ControlState, tree::UiTree};

#[derive(Clone, Copy)]
pub(super) enum Update {
    Immediate,
    Smooth {
        delay: f32,
        rate: f32,
    },
    /// UIS-036 (Q-2514): the value at once, the trail following at `rate` per second.
    Trail {
        rate: f32,
    },
}

pub(super) fn ratio(current: u64, maximum: u64, range: u32) -> i32 {
    let scaled = u128::from(current) * u128::from(range);
    let value = scaled.checked_div(u128::from(maximum)).unwrap_or_default();
    value.min(u128::from(range)) as i32
}

pub(super) fn update(tree: &mut UiTree, id: Option<NodeId>, range: i32, value: i32, update: Update) {
    let Some(node) = id.and_then(|id| tree.node_mut(id)) else {
        return;
    };
    let ControlState::Progress(bar) = &mut node.control else {
        return;
    };
    match update {
        Update::Immediate => bar.set(0, range, value),
        Update::Smooth { rate, delay } => bar.move_to(value, f64::from(rate), f64::from(delay)),
        Update::Trail { rate } => bar.trail_to(value, f64::from(rate)),
    }
}

/// UIS-036 (Q-2514): whether the progress control `id` has a trail image (role 2).
pub(super) fn has_trail(tree: &UiTree, id: Option<NodeId>) -> bool {
    id.and_then(|id| tree.node(id))
        .filter(|node| matches!(node.kind, NodeKind::Progress { .. }))
        .is_some_and(|node| {
            node.children().iter().any(|&child| {
                tree.node(child)
                    .is_some_and(|child| child.role == 2 && matches!(child.kind, NodeKind::Image { .. }))
            })
        })
}
