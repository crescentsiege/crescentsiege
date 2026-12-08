//! M13 registry windows and control diagnostics.

pub(crate) mod familiars;
mod form_choice;
mod fortune;
mod item_extras;
mod mall;
pub(crate) mod merchant_ui;
mod sale_board;
pub(crate) mod seal;
mod showcase;
pub(crate) mod stall_display;
mod stalls;

pub(crate) use merchant_ui::Merchants;

use std::collections::BTreeMap;

use cs_formats::layout::{
    NodeKind,
    registry::{Placement, Window, WindowLayout, WindowRegistry},
};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{
    NodeId,
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

use crate::hud::windows::BindingTree;
pub(crate) use companion::{paths, window_names};
use cs_profile::engine::ui_bindings::companion;

pub(crate) fn apply_window_layouts(profile: &Profile, registry: &mut WindowRegistry) {
    registry.remove(item_extras::TABS);
    if registry.contains_key(item_extras::PREVIEW)
        && let Some(asset) = profile.str("ixc.preview.tab_layout")
    {
        registry.insert(
            item_extras::TABS.into(),
            Window {
                layout: Some(WindowLayout::Shared(asset.into())),
                place: Placement::default(),
                centre_on: None,
                styles: Vec::new(),
                save_position: false,
                slide: None,
                template: false,
            },
        );
    }
}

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
        let mut created = Vec::new();
        for name in window_names(profile) {
            let template = if name == item_extras::TABS {
                if self.id(ui, item_extras::PREVIEW).is_none() {
                    continue;
                }
                false
            } else {
                let Some(definition) = profile.front_data().windows.get(name) else {
                    continue;
                };
                definition.template
            };
            let existing = ui
                .named_window(name)
                .or_else(|| self.ids.get(name).copied().filter(|id| ui.window(*id).is_some()));
            if let Some(id) = existing {
                ui.set_nation(id, nation);
            } else {
                let id = if template {
                    ui.instantiate(name, nation)
                } else {
                    ui.create(name, nation)
                };
                if let Some(id) = id {
                    self.ids.insert(name.into(), id);
                    created.push(id);
                }
            }
        }
        created
    }

    pub(crate) fn diagnose(
        &mut self,
        ui: &WindowManager,
        profile: &Profile,
        tables: &BTreeMap<String, cs_formats::table::Table>,
        mut missing: impl FnMut(&str, &str, &str),
    ) {
        self.controls.clear();
        for name in window_names(profile) {
            if name == item_extras::TABS && self.id(ui, item_extras::PREVIEW).is_none() {
                continue;
            }
            let id = ui.named_window(name).or_else(|| self.ids.get(name).copied());
            let Some(window) = id.and_then(|id| ui.window(id)) else {
                missing(name, name, "");
                continue;
            };
            if window.tree.root().is_none() {
                missing(name, name, "");
                continue;
            }
            let bindings =
                companion::expand_for(&BindingTree(&window.tree), profile, name, self.nation, tables);
            for path in bindings.missing_required() {
                missing(name, window.layout_asset().unwrap_or(name), path);
            }
            self.controls
                .entry(name.into())
                .or_default()
                .extend(bindings.controls());
        }
    }

    pub(crate) fn id(&self, ui: &WindowManager, name: &str) -> Option<WindowId> {
        let id = ui.named_window(name).or_else(|| self.ids.get(name).copied())?;
        ui.window(id)?.tree.root()?;
        Some(id)
    }

    pub(crate) fn control(&self, window: &str, path: &str) -> Option<NodeId> {
        self.controls.get(window)?.get(path).copied()
    }
}

type Kind = fn(&NodeKind) -> bool;

fn area(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Area { .. })
}

fn text(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Text(_))
}

pub(crate) fn field<'a>(value: &'a ProfileValue, name: &str) -> Option<&'a ProfileValue> {
    let ProfileValue::Record(fields) = value else {
        return None;
    };
    fields.get(name)
}

pub(crate) fn string(value: &ProfileValue) -> Option<&str> {
    let ProfileValue::Str(value) = value else {
        return None;
    };
    Some(value)
}

fn resolve_control(
    key: &str,
    window: &str,
    profile: &Profile,
    tree: &UiTree,
    canonical: &str,
    kind: Kind,
) -> Option<NodeId> {
    companion::resolve_control(key, window, profile, &BindingTree(tree), canonical, kind)
}

#[cfg(test)]
mod tests;
