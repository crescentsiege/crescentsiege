//! NQP-020A (Q-2420): the name of the NPC that opened a window, written once into the text control `nqp.npc_names`
//! names for that window.

use std::collections::BTreeSet;

use cs_profile::ProfileValue;

use crate::{
    front::{FrontRuntime, session::OutboxMessage},
    session::messages::{ClientMessage as WorldRequest, EntityId},
};

#[derive(Debug, Default)]
pub(super) struct State {
    /// The NPC of the last `Interact` or menu choice, while no other request of the player's followed it.
    opener: Option<EntityId>,
    /// The listed windows showing at the last look.
    shown: BTreeSet<String>,
    /// The listed windows showing that the opener's name was written into.
    named: BTreeSet<String>,
    /// While a world message is being observed: what the client sends in answer to it is not the player's.
    observing: bool,
}

impl FrontRuntime {
    /// NQP-020A (Q-2420): an `Interact` or menu choice makes its NPC the opener of the next window. Another request
    /// of the player's ends that, unless the window taking the keyboard is one the NPC's name was written into (a
    /// button of the NPC's own window). Moving, targeting and the requests the client sends on its own leave it, as
    /// do the dialogue's own answers to the NPC.
    pub(in crate::front) fn nqp_npc_names_request(&mut self, message: &OutboxMessage) {
        if self.nqp.npc_names.observing {
            return;
        }
        let windows = &self.ui.windows;
        let from_named = windows
            .keyboard_target()
            .and_then(|id| windows.window(id))
            .is_some_and(|view| self.nqp.npc_names.named.contains(view.name()));
        let state = &mut self.nqp.npc_names;
        match message {
            OutboxMessage::World(WorldRequest::Interact { target }) => state.opener = Some(*target),
            OutboxMessage::World(WorldRequest::NpcMenuChoice { npc, .. }) => state.opener = Some(*npc),
            OutboxMessage::World(
                WorldRequest::MoveInput { .. }
                | WorldRequest::Target { .. }
                | WorldRequest::TargetHpRequest { .. }
                | WorldRequest::ProjectileHit { .. },
            )
            | OutboxMessage::Front(..)
            | OutboxMessage::M10(_) => {}
            _ => {
                if !from_named {
                    state.opener = None;
                }
            }
        }
    }

    /// NQP-020A (Q-2420): marks the observing of a world message, during which the requests the client sends in
    /// answer to it (a window asking for its first page as it opens) leave the opener.
    pub(in crate::front) fn nqp_npc_names_observing(&mut self, observing: bool) {
        self.nqp.npc_names.observing = observing;
    }

    /// NQP-020A (Q-2420): each listed window that has just become shown gets the opener's name, as its name plate
    /// writes it without marks, when a world message opened it (`by_message`) and the NPC is still in view; opened any
    /// other way, or with the NPC gone, the text is emptied. A window already showing is not written again.
    pub(in crate::front) fn nqp_npc_names(&mut self, by_message: bool) {
        let Some(ProfileValue::Record(windows)) = self.content.profile.get("nqp.npc_names") else {
            return;
        };
        if windows.is_empty() {
            return;
        }
        let windows: Vec<(String, String)> = windows
            .iter()
            .filter_map(|(window, control)| match control {
                ProfileValue::Str(control) => Some((window.clone(), control.clone())),
                _ => None,
            })
            .collect();
        for (window, control) in windows {
            let id = self.ui.windows.named_window(&window);
            let showing = id
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|view| view.visible());
            let state = &mut self.nqp.npc_names;
            if !showing {
                state.shown.remove(&window);
                state.named.remove(&window);
                continue;
            }
            if !state.shown.insert(window.clone()) {
                continue;
            }
            let opener = if by_message { state.opener } else { None };
            let name = opener
                .and_then(|npc| self.world_entities()?.get(npc))
                .filter(|npc| crate::hud::subject_visible(npc))
                .map(|npc| self.content.entity_name(&self.options.language, npc).into_owned());
            if name.is_some() {
                self.nqp.npc_names.named.insert(window.clone());
            }
            if let Some(view) = id.and_then(|id| self.ui.windows.window_mut(id))
                && let Some(node) = view.tree.find(control.split('/'))
                && let Some(node) = view.tree.node_mut(node)
            {
                node.text = Some(name.unwrap_or_default());
            }
        }
    }
}
