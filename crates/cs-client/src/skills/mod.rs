//! The client skill modules (specs/2D).

pub mod buffs;
pub mod cast;
pub mod checks;
pub mod class_window;
pub mod cooldown;
pub mod hotbar;
pub(crate) mod sight;
pub mod window;

use cs_profile::engine::{hud::WindowRole, skills_ui::Window};

pub(crate) fn window_role(window: Window) -> Option<WindowRole> {
    match window {
        Window::Skills => Some(WindowRole::Skills),
        Window::ClassChange => Some(WindowRole::ClassChange),
        Window::Hotkeys => None,
    }
}

use crate::{front::FrontRuntime, items::inventory::Effect, session::messages::EntityId};

impl FrontRuntime {
    /// Queue a skill trigger for the current world frame's cast checks.
    pub fn request_cast(&mut self, skill: u32, target: Option<EntityId>) {
        self.request_cast_with_power(skill, target, None);
    }

    /// Queue a trigger from a power-bar control (SKC-050).
    pub fn request_cast_with_power(&mut self, skill: u32, target: Option<EntityId>, power: Option<u8>) {
        if self.world_entities.is_some() {
            let mut trigger = checks::Trigger::new(skill, target);
            trigger.power = power.filter(|&value| value <= 100);
            self.dispatch_skill_trigger(trigger, None);
        }
    }

    pub(crate) fn request_item_skill(&mut self, skill: u32, target: Option<EntityId>, effect: Effect) {
        let mut trigger = checks::Trigger::new(skill, target);
        trigger.item = Some(effect);
        self.dispatch_skill_trigger(trigger, None);
    }

    /// Buddy selection is an independent input to the client skill rule.
    pub fn set_skill_buddy(&mut self, target: Option<EntityId>) {
        if let Some(world) = &mut self.world_entities {
            world.skills.selected_buddy = target;
        }
    }
}

/// SKS-031 step 7 for a skill whose `forms` list is not empty: the caster must be in one of the forms, or in no form
/// (form 0) when the skill also sets `no_form` (Q-1023).
pub(crate) fn listed_forms_allow(in_forms: bool, form: u32, no_form: bool) -> bool {
    in_forms || (form == 0 && no_form)
}

#[cfg(test)]
mod form_tests {
    use super::listed_forms_allow;

    #[test]
    fn sks_031_forms_with_no_form_also_admit_the_untransformed_caster() {
        // In a listed form: allowed with or without `no_form`.
        assert!(listed_forms_allow(true, 81, false));
        assert!(listed_forms_allow(true, 81, true));
        // Untransformed: only with `no_form`.
        assert!(!listed_forms_allow(false, 0, false));
        assert!(listed_forms_allow(false, 0, true));
        // In another form: never.
        assert!(!listed_forms_allow(false, 82, true));
        assert!(!listed_forms_allow(false, 82, false));
    }
}
