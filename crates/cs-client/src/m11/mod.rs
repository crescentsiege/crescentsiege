//! M11 layouts and control bindings at world entry (CSC-001).

pub(crate) mod clan;
pub(crate) mod rankings;
mod result_keys;
mod social_bindings;
pub(crate) mod symbols;
pub(crate) mod war;

use std::collections::BTreeMap;

use cs_profile::Profile;
use cs_ui::{
    NodeId,
    windows::{WindowId, WindowManager},
};

pub(crate) use result_keys::{action_key, code_key};
pub(crate) use social_bindings::{apply_window_styles, instance_control};

use crate::hud::windows::BindingTree;
use cs_profile::engine::ui_bindings::social;

pub(crate) use social::window_names;

#[derive(Debug, Default)]
pub(crate) struct Windows {
    ids: BTreeMap<String, WindowId>,
    nation: u32,
    controls: BTreeMap<String, BTreeMap<String, NodeId>>,
}

impl Windows {
    pub(crate) fn register(
        &mut self,
        ui: &mut WindowManager,
        profile: &Profile,
        nation: u32,
    ) -> Vec<WindowId> {
        self.nation = nation;
        let previous = std::mem::take(&mut self.ids);
        let registry = &profile.front_data().windows;
        let mut created = Vec::new();
        for name in window_names(profile).collect::<std::collections::BTreeSet<_>>() {
            let Some(definition) = registry.get(name) else {
                continue;
            };
            let existing = ui
                .named_window(name)
                .or_else(|| previous.get(name).copied().filter(|&id| ui.window(id).is_some()));
            let id = if let Some(id) = existing {
                ui.set_nation(id, nation);
                Some(id)
            } else if definition.template {
                ui.instantiate(name, nation)
            } else {
                ui.create(name, nation)
            };
            if let Some(id) = id {
                if existing.is_none() {
                    created.push(id);
                }
                self.ids.insert(name.to_owned(), id);
            }
        }
        created
    }

    pub(crate) fn diagnose(
        &mut self,
        ui: &WindowManager,
        profile: &Profile,
        mut missing: impl FnMut(&str, &str, &str),
    ) {
        self.controls.clear();
        for name in window_names(profile) {
            let Some(window) = self.ids.get(name).and_then(|&id| ui.window(id)) else {
                missing(name, name, "");
                continue;
            };
            if window.tree.root().is_none() {
                missing(name, name, "");
                continue;
            }
            let bindings = social::expand_for(&BindingTree(&window.tree), profile, name, self.nation);
            for path in bindings.missing_required() {
                missing(name, window.layout_asset().unwrap_or(name), path);
            }
            self.controls.insert(name.to_owned(), bindings.controls());
        }
    }

    pub(crate) fn id(&self, window: &str) -> Option<WindowId> {
        self.ids.get(window).copied()
    }

    pub(crate) fn control(&self, window: &str, path: &str) -> Option<NodeId> {
        self.controls.get(window)?.get(path).copied()
    }
}
