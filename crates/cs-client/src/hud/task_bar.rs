//! Task bar variants, viewport geometry and delayed buttons (HUD-030 to HUD-035).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::strings::format::{Formatter, Value};
use cs_profile::engine::hud::{HudString, TaskbarButton, WindowRole};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    tree::{ButtonVisual, UiTree},
    windows::WindowManager,
};

use super::{
    Text,
    bars::{self, Update},
    exp::Experience,
    hp_bar::scaled,
    windows::{Lookup, Windows, set_text},
};

const VARIANTS: [&str; 2] = ["base_task00", "base_task01"];
const ROLE: WindowRole = WindowRole::TaskBar;

#[derive(Debug)]
pub(super) struct TaskBar {
    pub variant: usize,
    pub buttons: Vec<TaskbarButton>,
    pending: Vec<(f64, usize)>,
    blinking: BTreeSet<String>,
}

impl TaskBar {
    pub fn new(start: u8, buttons: Vec<TaskbarButton>) -> Self {
        Self {
            variant: usize::from(start == 1),
            buttons,
            pending: Vec::new(),
            blinking: BTreeSet::new(),
        }
    }

    pub fn stretch(&self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>, overlap: f32) {
        let viewport = ui.viewport()[0].min(i32::MAX as u32) as i32;
        let overlap = scaled(ui, overlap);
        let Some(id) = windows.id(ROLE) else { return };
        let Some(window) = ui.window(id) else { return };
        let [_, top, _, bottom] = window.rect();
        ui.move_to(id, [0, top]);
        ui.set_region(id, [0, top, viewport, bottom]);
        let Some(tree) = windows.tree_mut(ui, ROLE) else {
            return;
        };
        for variant in VARIANTS {
            let lookup = Lookup::new(text.profile, ROLE, tree, Some(variant));
            if let Some(group) = lookup.find(tree, variant).and_then(|id| tree.node_mut(id)) {
                group.rect[2] = viewport.max(group.rect[0]);
            }
            let Some(group) = lookup.find(tree, "base_right") else {
                continue;
            };
            let Some(right) = tree.node(group).map(|node| node.rect[2]) else {
                continue;
            };
            shift(tree, group, viewport.saturating_sub(right));
            let Some(right_start) = tree.node(group).map(|node| node.rect[0]) else {
                continue;
            };
            for (id, edge) in [
                ("progress_exp", right_start.saturating_add(overlap)),
                ("str_usernotice", right_start.saturating_add(overlap)),
                ("img_bg", right_start),
            ] {
                if let Some(node) = lookup.find(tree, id).and_then(|id| tree.node_mut(id)) {
                    node.rect[2] = edge.max(node.rect[0]);
                }
            }
            if let Some([left, _, right, _]) = lookup
                .find(tree, "img_bg")
                .and_then(|id| tree.node(id))
                .map(|node| node.rect)
                && let Some(exp) = lookup.find(tree, "str_exp").and_then(|id| tree.node_mut(id))
            {
                let centre = left.saturating_add(right.saturating_sub(left) / 2);
                let half = exp.rect[2].saturating_sub(exp.rect[0]) / 2;
                exp.rect[0] = centre.saturating_sub(half);
                exp.rect[2] = centre.saturating_add(half);
            }
        }
    }

    pub fn experience(&self, tree: &mut UiTree, text: Text<'_>, experience: Experience, update: Update) {
        for variant in VARIANTS {
            let lookup = Lookup::new(text.profile, ROLE, tree, Some(variant));
            let progress = lookup.find(tree, "progress_exp");
            let value = bars::ratio(experience.value, experience.next, 10_000);
            bars::update(tree, progress, 10_000, value, update);
            let template = text.catalog.resolve(text.language, HudString::ExpValue.id());
            let label = Formatter::new(template.language)
                .with_default_float_precision(2)
                .format(&template.text, |name| {
                    (name == "percent").then_some(Value::Float(experience.percent()))
                });
            set_text(tree, lookup.find(tree, "str_exp"), label);
        }
    }

    pub fn visibility(&self, tree: &mut UiTree, text: Text<'_>, player: Player) {
        let mut buttons = BTreeMap::new();
        for (index, variant) in VARIANTS.into_iter().enumerate() {
            let lookup = Lookup::new(text.profile, ROLE, tree, Some(variant));
            if let Some(group) = lookup.find(tree, variant) {
                tree.set_hidden(group, self.variant != index);
            }
            for row in &self.buttons {
                if let Some(id) = lookup.find(tree, &row.control).filter(|&id| is_button(tree, id)) {
                    let shown = buttons.entry(id).or_insert(false);
                    *shown |= row.show_when.iter().all(|term| player.matches(term));
                }
            }
        }
        for (id, shown) in buttons {
            tree.set_hidden(id, !shown);
        }
    }

    pub fn blink(&mut self, controls: impl IntoIterator<Item = String>) {
        self.blinking
            .extend(controls.into_iter().map(|id| id.to_ascii_lowercase()));
    }

    pub fn show_blink(&self, tree: &mut UiTree, text: Text<'_>, controls: &[String]) {
        for variant in VARIANTS {
            let lookup = Lookup::new(text.profile, ROLE, tree, Some(variant));
            for id in controls {
                if let Some(node) = lookup.find(tree, id).and_then(|id| tree.node_mut(id))
                    && matches!(node.control, ControlState::Button(_))
                    && node.button_visual != ButtonVisual::Disabled
                {
                    if self.blinking.contains(&id.to_ascii_lowercase()) {
                        node.button_visual = ButtonVisual::Blinking;
                    } else if node.button_visual == ButtonVisual::Blinking {
                        node.button_visual = ButtonVisual::Normal;
                    }
                }
            }
        }
    }

    #[cfg(feature = "dev")]
    pub(super) fn visible_control(
        &self,
        tree: &UiTree,
        profile: &cs_profile::Profile,
        role: &str,
    ) -> Option<[i32; 4]> {
        let lookup = Lookup::new(profile, ROLE, tree, VARIANTS.get(self.variant).copied());
        let id = lookup.find(tree, role)?;
        tree.is_visible(id)
            .then(|| tree.node(id).map(|node| node.rect))
            .flatten()
    }

    pub fn click(&mut self, tree: &UiTree, text: Text<'_>, frame: &UiFrame, player: Player, now: f64) {
        let lookup = Lookup::new(text.profile, ROLE, tree, VARIANTS.get(self.variant).copied());
        let clicked = |canonical: &str| clicked(tree, &lookup, frame, canonical);
        self.blinking.retain(|control| !clicked(control.as_str()));
        if clicked("btn_change") {
            self.variant ^= 1;
            return;
        }
        for (index, button) in self.buttons.iter().enumerate() {
            if player.button_block(button).is_none() && clicked(&button.control) {
                let deadline = now + f64::from(button.delay);
                let next = self.pending.partition_point(|&(time, _)| time <= deadline);
                self.pending.insert(next, (deadline, index));
            }
        }
    }

    pub fn ready(&mut self, now: f64) -> Vec<TaskbarButton> {
        let end = self.pending.partition_point(|&(time, _)| time <= now + 0.000_001);
        self.pending
            .drain(..end)
            .filter_map(|(_, index)| self.buttons.get(index).cloned())
            .collect()
    }

    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }
}

fn shift(tree: &mut UiTree, id: NodeId, x: i32) {
    let Some(node) = tree.node_mut(id) else { return };
    let [l, t, r, b] = node.rect;
    node.rect = [l.saturating_add(x), t, r.saturating_add(x), b];
    let offset = |[l, t, r, b]: [i32; 4]| [l.saturating_add(x), t, r.saturating_add(x), b];
    node.drag = node.drag.map(offset);
    node.hit = node.hit.map(offset);
    for child in node.children().to_vec() {
        shift(tree, child, x);
    }
}

pub(super) fn clicked(tree: &UiTree, lookup: &Lookup<'_>, frame: &UiFrame, control: &str) -> bool {
    lookup.find(tree, control).is_some_and(|id| {
        tree.is_visible(id) && is_button(tree, id) && frame.events.contains(&UiEvent::Click { node: id })
    })
}

fn is_button(tree: &UiTree, id: NodeId) -> bool {
    tree.node(id)
        .is_some_and(|node| matches!(node.control, ControlState::Button(_)))
}

#[derive(Clone, Copy)]
pub(crate) struct Player {
    pub zone: u16,
    pub nation: u8,
    pub gm_level: u8,
    pub gm: bool,
    pub sitting: bool,
    pub still: bool,
    pub helper_ready: bool,
    pub party: bool,
    pub in_party: bool,
    pub party_leader: bool,
    pub recruiting: bool,
}

impl Player {
    pub(crate) fn button_block(self, button: &TaskbarButton) -> Option<&str> {
        if button.off_zones.contains(&self.zone) {
            return Some("off_zones excludes the current zone");
        }
        button
            .show_when
            .iter()
            .find(|term| !self.matches(term))
            .map(String::as_str)
    }

    pub(crate) fn matches(self, term: &str) -> bool {
        match term {
            "sitting" => self.sitting,
            "party" => self.party,
            "in_party" | "me:in_party" => self.in_party,
            "party_leader" | "me:party_leader" => self.party_leader,
            "recruiting" | "me:recruiting" => self.recruiting,
            "standing" => !self.sitting,
            "helper_locked" => !self.helper_ready,
            "helper_ready" => self.helper_ready,
            _ => {
                term.strip_prefix("nation:")
                    .and_then(|nation| nation.parse::<u8>().ok())
                    == Some(self.nation)
            }
        }
    }
}
