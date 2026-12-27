//! M10 window registration and diagnostics for the client foundation.

mod helper;
mod npc;
pub(crate) mod overlay;
mod scenes;
pub use scenes::end_screen::EndScreen;

use std::collections::BTreeMap;

use cs_formats::layout::{
    Layout, NodeKind, WindowStyle,
    registry::{Placement, WindowLayout, WindowRegistry},
};
use cs_profile::Profile;
use cs_ui::{
    NodeId,
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

pub(crate) use foundation::{columns as board_columns, row_count as board_row_count};

pub(crate) use helper::{service_help, town, world_map::runtime as map};
pub(crate) use npc::warp_objects::Motions;
pub use npc::world_clock::ServerClock;
pub(crate) use npc::world_clock::WorldClock;

use crate::hud::windows::BindingTree;
use cs_profile::engine::ui_bindings::foundation;

pub(crate) use foundation::{STRIP_PREFIX, field, profile_str, window_names};

pub(crate) fn apply_window_styles(registry: &mut WindowRegistry, layouts: &mut BTreeMap<String, Layout>) {
    for (name, window) in registry {
        let styles: &[_] = if foundation::is_story(name) {
            // The story runtime owns when an overlay releases the other windows.
            window.styles.retain(|style| *style != WindowStyle::HidesOthers);
            match &mut window.layout {
                Some(WindowLayout::Shared(asset)) => story_layout(asset, layouts),
                Some(WindowLayout::ByNation(assets)) => {
                    for asset in assets.values_mut() {
                        story_layout(asset, layouts);
                    }
                }
                None => {}
            }
            if let Placement::ByWidth(variants) = &mut window.place {
                for variant in variants {
                    story_layout(&mut variant.layout, layouts);
                }
            }
            &[WindowStyle::AlwaysOnTop, WindowStyle::KeepOnHideAll]
        } else {
            &[]
        };
        for &style in styles {
            if !window.styles.contains(&style) {
                window.styles.push(style);
            }
        }
    }
}

fn story_layout(asset: &mut String, layouts: &mut BTreeMap<String, Layout>) {
    let Some(layout) = layouts.get(asset) else { return };
    let NodeKind::Window { styles } = &layout.root.kind else {
        return;
    };
    if !styles.contains(&WindowStyle::HidesOthers) {
        return;
    }
    let mut layout = layout.clone();
    if let NodeKind::Window { styles } = &mut layout.root.kind {
        styles.retain(|style| *style != WindowStyle::HidesOthers);
    }
    // Keep the source layout available to any other window that uses it.
    let mut index = layouts.len();
    loop {
        let id = format!("ui/.story/{index}.cslayout");
        if let std::collections::btree_map::Entry::Vacant(entry) = layouts.entry(id.clone()) {
            entry.insert(layout);
            *asset = id;
            return;
        }
        index += 1;
    }
}

pub(crate) fn resolve_control(profile: &Profile, tree: &UiTree, window: &str, role: &str) -> Option<NodeId> {
    foundation::resolve_control(profile, &BindingTree(tree), window, role)
}

pub(crate) fn resolve_control_for_nation(
    profile: &Profile,
    tree: &UiTree,
    window: &str,
    role: &str,
    nation: u32,
) -> Option<NodeId> {
    foundation::resolve_control_for_nation(profile, &BindingTree(tree), window, role, nation)
}

#[derive(Debug, Default)]
pub(crate) struct Windows {
    nation: u32,
    ids: BTreeMap<String, WindowId>,
    controls: BTreeMap<String, BTreeMap<String, NodeId>>,
}

impl Windows {
    pub(crate) fn register(
        &mut self,
        ui: &mut WindowManager,
        registry: &WindowRegistry,
        nation: u32,
    ) -> Vec<WindowId> {
        self.nation = nation;
        let previous = std::mem::take(&mut self.ids);
        let mut created = Vec::new();
        for name in window_names(registry) {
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
                // UIS-023 with WKC-050: an `event_strip_<style>` entry's own window never holds an item; the strip
                // shows each item in a window of its own made from the layout. So a restore of an explicit
                // `ui.hide_all.restore` list naming the style (as closing the world map does, HLP-068) shows only
                // the items in use, never this empty window at its unplaced position.
                if name.starts_with(STRIP_PREFIX) {
                    ui.set_restore_eligible(id, false);
                }
                self.ids.insert(name.to_owned(), id);
                if existing.is_none() {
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
        map_pages: Option<&cs_formats::table::Table>,
        // The window, its layout, the control, and whether the control was found with the wrong kind (HLP-001).
        mut missing: impl FnMut(&str, &str, &str, bool),
    ) {
        self.controls.clear();
        for name in window_names(&profile.front_data().windows) {
            let Some(window) = self.ids.get(name).and_then(|&id| ui.window(id)) else {
                missing(name, name, "", false);
                continue;
            };
            if window.tree.root().is_none() {
                missing(name, name, "", false);
                continue;
            }
            let bindings =
                foundation::expand(&BindingTree(&window.tree), profile, name, self.nation, map_pages);
            for (path, wrong_kind) in bindings.unresolved_required() {
                missing(name, window.layout_asset().unwrap_or(name), path, wrong_kind);
            }
            self.controls.insert(name.to_owned(), bindings.controls());
        }
    }

    pub(crate) fn control(&self, window: &str, canonical: &str) -> Option<NodeId> {
        self.controls.get(window)?.get(canonical).copied()
    }
}
