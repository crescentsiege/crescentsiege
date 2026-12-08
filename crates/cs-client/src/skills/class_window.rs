//! Class-change offers and requests (SKC-080–082).

use cs_profile::{
    Profile,
    engine::{
        hud::WindowRole,
        skills_ui::{Rows, Window},
    },
};
use cs_ui::{UiEvent, UiFrame, controls::ControlState, windows::WindowManager};
use cs_world::{
    effects::{
        motion::Motion,
        request::{Destination, EffectRequest, EntityJoint},
    },
    entities::Entity,
};

use crate::{
    hud::windows::Windows,
    session::messages::{ClientMessage, EntityId},
};

const ROLE: WindowRole = WindowRole::ClassChange;

#[derive(Debug, Default)]
pub(crate) struct ClassWindow {
    offered: Option<(EntityId, u16)>,
}

impl ClassWindow {
    pub(crate) fn open(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        offered: Option<(EntityId, u16)>,
        labels: [Option<String>; 3],
        is_offer: bool,
    ) {
        let Some(id) = windows.id(ROLE).filter(|_| windows.has_layout(ui, ROLE)) else {
            return;
        };
        self.offered = offered;
        for (name, label) in ["message", "warning", "info"].into_iter().zip(labels) {
            if let Some(node) = windows
                .skill_control(ui, Window::ClassChange, name)
                .and_then(|node| ui.window_mut(id)?.tree.node_mut(node))
                && let ControlState::Text(state) = &mut node.control
            {
                node.hidden = label.is_none();
                node.text = label;
                state.markup = false;
                state.spans = None;
            }
        }
        for (name, shown) in [
            ("ok", !is_offer),
            ("cancel", is_offer),
            ("accept", offered.is_some()),
        ] {
            if let Some(node) = windows.skill_control(ui, Window::ClassChange, name)
                && let Some(window) = ui.window_mut(id)
            {
                window.tree.set_hidden(node, !shown);
            }
        }
        if !ui.show(id, false) {
            ui.focus(id);
        }
    }

    pub(crate) fn input(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        frame: &UiFrame,
    ) -> Option<ClientMessage> {
        let id = windows.id(ROLE)?;
        let Some(window) = ui.window(id).filter(|window| window.accepts_input()) else {
            self.offered = None;
            return None;
        };
        let clicked = |name| {
            windows
                .skill_control(ui, Window::ClassChange, name)
                .is_some_and(|node| {
                    window.tree.is_visible(node) && frame.events.contains(&UiEvent::Click { node })
                })
        };
        let request = if clicked("accept") {
            self.offered
                .map(|(npc, class)| ClientMessage::ClassChange { npc, class })
        } else if clicked("ok") || clicked("cancel") {
            None
        } else {
            return None;
        };
        self.close(windows, ui);
        request
    }

    pub(crate) fn close(&mut self, windows: &Windows, ui: &mut WindowManager) {
        self.offered = None;
        windows.show(ui, ROLE, false);
    }
}

pub(crate) fn effect(profile: &Profile, character: &Entity) -> Option<EffectRequest> {
    if !character.kind.is_character() {
        return None;
    }
    let row = Rows::from_profile(profile)
        .class_change_effects
        .into_iter()
        .find(|row| row.nation == 0 || row.nation == character.nation)?;
    let endpoint = EntityJoint {
        entity: character.id,
        joint: -1,
    };
    Some(EffectRequest {
        effect_id: row.effect,
        source: Some(endpoint),
        destination: Destination::Entity(endpoint),
        motion: Motion::Unspecified,
        tag: None,
    })
}
