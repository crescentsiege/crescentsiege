//! Layout texture holds and delayed releases (LAY-002).

use std::collections::{BTreeSet, HashMap};

use cs_formats::layout::{LayoutNode, NodeKind, Residency};

use crate::{NodeId, UiEvent, tree::UiTree};

#[derive(Default)]
pub(super) struct TextureHolds {
    held: BTreeSet<String>,
    open_linger: HashMap<Option<NodeId>, String>,
    expiry: HashMap<String, f64>,
    now: f64,
}

impl TextureHolds {
    pub fn update<'a>(
        &mut self,
        layouts: impl Iterator<Item = &'a LayoutNode>,
        trees: impl Iterator<Item = &'a UiTree>,
        tooltip: Option<(&str, Residency)>,
        dt: f64,
        linger: f64,
        events: &mut Vec<UiEvent>,
    ) {
        self.now += dt;
        let mut wanted = BTreeSet::new();
        for root in layouts {
            collect_always(root, Residency::OnOpen, &mut wanted);
        }
        let mut open_linger = HashMap::new();
        for tree in trees {
            for (id, node) in tree.nodes() {
                if let NodeKind::Image {
                    texture: Some(asset), ..
                } = &node.kind
                {
                    wanted.insert(asset.clone());
                    if effective_policy(tree, id) == Residency::Linger {
                        open_linger.insert(Some(id), asset.clone());
                    }
                }
            }
        }
        if let Some((asset, policy)) = tooltip {
            wanted.insert(asset.to_owned());
            if policy == Residency::Linger {
                // The tooltip overlay has one stable hold even as it changes targets.
                open_linger.insert(None, asset.to_owned());
            }
        }
        for (id, asset) in self.open_linger.drain() {
            if open_linger.get(&id) != Some(&asset) {
                self.expiry.insert(asset, self.now + linger);
            }
        }
        self.open_linger = open_linger;
        self.expiry.retain(|asset, deadline| {
            if self.now >= *deadline {
                return false;
            }
            wanted.insert(asset.clone());
            true
        });
        for asset in wanted.difference(&self.held) {
            events.push(UiEvent::TextureHold {
                asset: asset.clone(),
                held: true,
            });
        }
        for asset in self.held.difference(&wanted) {
            events.push(UiEvent::TextureHold {
                asset: asset.clone(),
                held: false,
            });
        }
        self.held = wanted;
    }
}

fn effective_policy(tree: &UiTree, mut id: NodeId) -> Residency {
    while let Some(node) = tree.node(id) {
        if node.resident != Residency::OnOpen {
            return node.resident;
        }
        let Some(parent) = node.parent() else { break };
        id = parent;
    }
    Residency::OnOpen
}

fn collect_always(node: &LayoutNode, inherited: Residency, wanted: &mut BTreeSet<String>) {
    let policy = if node.resident == Residency::OnOpen {
        inherited
    } else {
        node.resident
    };
    if policy == Residency::Always
        && let NodeKind::Image {
            texture: Some(asset), ..
        } = &node.kind
    {
        wanted.insert(asset.clone());
    }
    for child in &node.children {
        collect_always(child, policy, wanted);
    }
}
