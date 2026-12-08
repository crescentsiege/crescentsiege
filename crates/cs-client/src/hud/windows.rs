//! Registry windows and the HUD-002 ordered, direct-child lookup.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::layout::NodeKind;
use cs_profile::{
    Profile,
    engine::{
        hud::WindowRole,
        skills_ui::{Window, layouts},
    },
};
use cs_ui::{
    NodeId,
    controls::ControlState,
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

use cs_profile::engine::ui_bindings::hud as hud_bindings;

#[derive(Debug, Default)]
pub(crate) struct Windows {
    ids: BTreeMap<&'static str, WindowId>,
    missing: BTreeSet<(String, String, String)>,
    m10: crate::m10::Windows,
    m11: crate::m11::Windows,
    m12: crate::m12::Windows,
    pub(crate) m13: crate::m13::Windows,
    skill_bindings: BTreeMap<&'static str, layouts::Bindings>,
}

impl Windows {
    pub fn create(&mut self, windows: &mut WindowManager, profile: &Profile, nation: u32) -> Vec<WindowId> {
        self.ids.clear();
        self.skill_bindings.clear();
        let mut created = Vec::new();
        for &role in WindowRole::ALL {
            let name = role.name();
            // Whispers are instantiated by partner. The front runtime owns the exit menu.
            if matches!(
                role,
                WindowRole::WhisperOpen | WindowRole::WhisperFolded | WindowRole::ExitMenu
            ) {
                continue;
            }
            if !profile.front_data().windows.contains_key(name) {
                self.warn(name, name, "");
                continue;
            }
            if let Some(id) = windows.create(name, nation) {
                self.ids.insert(name, id);
                if matches!(role, WindowRole::Chat | WindowRole::CommandPrompt) {
                    windows.prioritise_entry(id);
                }
                created.push(id);
                if matches!(
                    role,
                    WindowRole::HpBar
                        | WindowRole::TaskBar
                        | WindowRole::Hotkeys
                        | WindowRole::Chat
                        | WindowRole::InfoBox
                ) && self.has_layout(windows, role)
                {
                    windows.show_without_opening(id, true);
                }
            }
        }
        created.extend(self.m10.register(windows, &profile.front_data().windows, nation));
        created.extend(self.m11.register(windows, profile, nation));
        created.extend(self.m12.register(windows, profile, nation));
        created.extend(self.m13.register(windows, profile, nation));
        created
    }

    pub fn missing(&self) -> impl Iterator<Item = (&str, &str)> {
        self.missing
            .iter()
            .map(|(_, layout, control)| (layout.as_str(), control.as_str()))
    }

    #[cfg(feature = "dev")]
    pub(crate) fn missing_required(&self) -> impl Iterator<Item = (&str, &str)> {
        self.missing
            .iter()
            .filter_map(|(window, _, path)| (!path.is_empty()).then_some((window.as_str(), path.as_str())))
    }

    pub fn id(&self, role: WindowRole) -> Option<WindowId> {
        self.ids.get(role.name()).copied()
    }

    pub fn has_layout(&self, windows: &WindowManager, role: WindowRole) -> bool {
        self.tree(windows, role).and_then(UiTree::root).is_some()
    }

    pub fn tree<'a>(&self, windows: &'a WindowManager, role: WindowRole) -> Option<&'a UiTree> {
        Some(&windows.window(self.id(role)?)?.tree)
    }

    pub fn tree_mut<'a>(&self, windows: &'a mut WindowManager, role: WindowRole) -> Option<&'a mut UiTree> {
        Some(&mut windows.window_mut(self.id(role)?)?.tree)
    }

    pub fn visible(&self, windows: &WindowManager, role: WindowRole) -> bool {
        self.id(role)
            .and_then(|id| windows.window(id))
            .is_some_and(|window| window.visible())
    }

    pub fn show(&self, windows: &mut WindowManager, role: WindowRole, show: bool) {
        if let Some(id) = self.id(role) {
            if show && self.has_layout(windows, role) {
                windows.show(id, true);
            } else {
                windows.hide(id);
            }
        }
    }

    pub fn place_notice_and_target(&self, ui: &mut WindowManager, gap: i32) {
        use WindowRole::{HpBar, TargetBar, TopNotice};
        let width = ui.viewport()[0].min(i32::MAX as u32) as i32;
        let centre = |[l, _, r, _]: [i32; 4]| width.saturating_sub(r.saturating_sub(l)) / 2;
        let mut target_top = 0;
        if let Some(notice) = self.id(TopNotice)
            && let Some(window) = ui.window(notice).filter(|window| window.visible())
        {
            let rect = window.rect();
            target_top = rect[3].saturating_sub(rect[1]);
            let min = self
                .tree(ui, HpBar)
                .and_then(|tree| tree.node(tree.root()?)?.drag)
                .map_or(0, |[l, _, r, _]| r.saturating_sub(l).saturating_add(gap));
            ui.move_to(notice, [centre(rect).max(min), 0]);
        }
        if let Some(target) = self.id(TargetBar)
            && let Some(window) = ui.window(target).filter(|window| window.visible())
        {
            ui.move_to(target, [centre(window.rect()), target_top]);
        }
    }

    pub fn diagnose(
        &mut self,
        windows: &WindowManager,
        profile: &Profile,
        tables: &BTreeMap<String, cs_formats::table::Table>,
        class: u16,
    ) {
        for &role in WindowRole::ALL {
            let Some(window) = self.id(role).and_then(|id| windows.window(id)) else {
                continue;
            };
            if window.tree.root().is_none() {
                self.warn(role.name(), window.layout_asset().unwrap_or(role.name()), "");
                continue;
            }
            let tree = BindingTree(&window.tree);
            let bindings = match window.tree.nation() {
                Some(nation) => hud_bindings::expand_for_nation(&tree, profile, role, nation),
                None => hud_bindings::expand(&tree, profile, role),
            };
            for path in bindings.missing_required() {
                self.warn(role.name(), window.layout_asset().unwrap_or(role.name()), path);
            }
        }
        self.diagnose_skills(windows, profile, tables.get("skill_trees"), class);
        let missing = &mut self.missing;
        self.m11.diagnose(windows, profile, |window, layout, control| {
            warn(missing, window, layout, control);
        });
        self.m10.diagnose(
            windows,
            profile,
            tables.get("world_map_pages"),
            |window, layout, control| {
                warn(missing, window, layout, control);
            },
        );
        self.m13
            .diagnose(windows, profile, tables, |window, layout, control| {
                warn(missing, window, layout, control);
            });
    }

    pub(super) fn diagnose_skills(
        &mut self,
        windows: &WindowManager,
        profile: &Profile,
        trees: Option<&cs_formats::table::Table>,
        class: u16,
    ) {
        for &role in WindowRole::ALL {
            let Some(skill_window) = role.skill_window() else {
                continue;
            };
            let Some(asset) = self
                .id(role)
                .and_then(|id| windows.window(id))
                .and_then(|window| window.layout_asset())
            else {
                continue;
            };
            let Some(layout) = windows.layout(asset) else {
                continue;
            };
            self.missing
                .retain(|(name, _, path)| name != role.name() || path.is_empty());
            let bindings = layouts::resolve_for(skill_window, profile, &layout.root, Some(class), trees);
            for control in &bindings.missing {
                self.warn(role.name(), asset, control);
            }
            self.skill_bindings.insert(role.name(), bindings);
        }
    }

    pub(crate) fn diagnose_m12(
        &mut self,
        ui: &mut WindowManager,
        profile: &Profile,
        board_sections: Option<&cs_formats::table::Table>,
        nation: u32,
    ) {
        let missing = &mut self.missing;
        self.m12
            .diagnose(ui, profile, board_sections, nation, |window, layout, control| {
                warn(missing, window, layout, control);
            });
    }

    pub(super) fn m12_window(&self, name: &str) -> Option<WindowId> {
        self.m12.id(name)
    }

    pub(super) fn m12_control(&self, window: &str, path: &str) -> Option<NodeId> {
        self.m12.control(window, path)
    }

    pub(super) fn m13_control(&self, window: &str, path: &str) -> Option<NodeId> {
        self.m13.control(window, path)
    }

    pub(crate) fn bindings_for_skill(&self, window: Window) -> Option<&layouts::Bindings> {
        self.skill_bindings.get(window.name())
    }

    pub fn skill_control(&self, ui: &WindowManager, window: Window, canonical: &str) -> Option<NodeId> {
        let tree = self.tree(ui, crate::skills::window_role(window)?)?;
        let path = self.skill_bindings.get(window.name())?.control(canonical)?;
        path.iter().try_fold(tree.root()?, |parent, &slot| {
            tree.node(parent)?.children().get(slot).copied()
        })
    }

    pub(super) fn m10_control(&self, window: &str, canonical: &str) -> Option<NodeId> {
        self.m10.control(window, canonical)
    }

    pub(crate) fn m11_window(&self, window: &str) -> Option<WindowId> {
        self.m11.id(window)
    }

    pub(super) fn m11_control(&self, window: &str, path: &str) -> Option<NodeId> {
        self.m11.control(window, path)
    }

    pub(crate) fn warn(&mut self, window: &str, layout: &str, control: &str) {
        warn(&mut self.missing, window, layout, control);
    }
}

fn warn(missing: &mut BTreeSet<(String, String, String)>, window: &str, layout: &str, control: &str) {
    if missing.insert((window.into(), layout.into(), control.into())) {
        tracing::warn!(window, layout, control, "HUD window or control did not resolve");
    }
}

pub(crate) struct BindingTree<'a>(pub &'a UiTree);

impl cs_profile::engine::ui_bindings::Tree for BindingTree<'_> {
    type Id = NodeId;

    fn root(&self) -> Option<NodeId> {
        self.0.root()
    }

    fn node(&self, id: NodeId) -> Option<cs_profile::engine::ui_bindings::Node<'_, NodeId>> {
        let node = self.0.node(id)?;
        Some(cs_profile::engine::ui_bindings::Node {
            control_id: &node.control_id,
            kind: &node.kind,
            children: node.children(),
        })
    }

    fn find_from(&self, root: NodeId, ids: impl IntoIterator<Item = impl AsRef<str>>) -> Option<NodeId> {
        self.0.find_from(root, ids)
    }
}

pub(crate) struct Lookup<'a>(hud_bindings::Lookup<'a, NodeId>);

impl<'a> Lookup<'a> {
    pub fn new(profile: &'a Profile, role: WindowRole, tree: &UiTree, variant: Option<&str>) -> Self {
        let binding_tree = BindingTree(tree);
        Self(match tree.nation() {
            Some(nation) => hud_bindings::Lookup::for_nation(profile, role, &binding_tree, variant, nation),
            None => hud_bindings::Lookup::new(profile, role, &binding_tree, variant),
        })
    }
    pub fn find(&self, tree: &UiTree, canonical: &str) -> Option<NodeId> {
        self.0.find(&BindingTree(tree), canonical)
    }
    pub(crate) fn find_text(&self, tree: &UiTree, canonical: &str) -> Option<NodeId> {
        self.0.find_text(&BindingTree(tree), canonical)
    }
}

pub(crate) fn child_path(
    tree: &UiTree,
    parent: NodeId,
    path: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<NodeId> {
    cs_profile::engine::ui_bindings::child_path(&BindingTree(tree), parent, path, kind)
}

/// HUD-002 ordered group lookup with GST-012 control paths.
pub(crate) fn find_control<'a>(
    tree: &UiTree,
    groups: impl IntoIterator<Item = NodeId>,
    path: impl IntoIterator<Item = &'a str> + Clone,
) -> Option<NodeId> {
    groups
        .into_iter()
        .find_map(|group| tree.find_from(group, path.clone()))
}

pub(super) fn range_slider(tree: &UiTree, node: NodeId) -> Option<NodeId> {
    let control = tree.node(node)?;
    match control.control {
        ControlState::Slider(_) => Some(node),
        ControlState::Scrollbar(_) => control.children().iter().rev().copied().find(|&id| {
            tree.node(id)
                .is_some_and(|child| child.role == 0 && matches!(child.control, ControlState::Slider(_)))
        }),
        _ => None,
    }
}

pub(super) fn set_text(tree: &mut UiTree, id: Option<NodeId>, text: String) {
    if let Some(node) = id.and_then(|id| tree.node_mut(id))
        && let ControlState::Text(state) = &mut node.control
    {
        state.markup = false;
        state.spans = None;
        node.text = Some(text);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use cs_formats::layout::{self, registry};
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };

    #[allow(clippy::unwrap_used)]
    pub(crate) fn familiar_bar(missing_attack: bool, first_slot: bool) -> Windows {
        let registry = "[familiar_bar]\nlayout='ui/fixture.cslayout'\n";
        let mut layout = String::from(
            "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,80,20]\n             [[root.children]]\nid='group_layout_0'\nkind='window'\nrect=[0,0,80,20]\n",
        );
        for id in [
            "btn_attack",
            "btn_layout",
            "btn_stance_assist",
            "btn_stance_protect",
            "btn_stance_loot",
            "btn_stance_hide",
            "btn_stance_guard",
            "btn_stance_hold",
            "btn_stance_watch",
            "btn_stance_formation",
            "btn_stance_rest",
        ] {
            if !missing_attack || id != "btn_attack" {
                layout.push_str(&format!(
                    "[[root.children.children]]\nid='{id}'\nkind='button'\nrect=[0,0,10,10]\n"
                ));
            }
        }
        if first_slot {
            layout.push_str(
            "[[root.children.children]]\nid='area_slot_0'\nkind='area'\nrect=[10,0,20,10]\narea_kind=0\n             [[root.children.children]]\nid='txt_count_0'\nkind='text'\nrect=[10,0,20,10]\nfont={role='ui',size=10}\n",
        );
        }
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='binding-test'\nversion='1.0.0'\nprofile_api='1.0'\n",
                )
                .with(registry::ASSET_ID, registry),
            &schema,
            &tables,
        )
        .unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [100, 100],
            Default::default(),
        )
        .unwrap();
        ui.insert_layout(
            "ui/fixture.cslayout".into(),
            layout::read(layout.as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.create(&mut ui, &profile, 1);
        windows.diagnose(&ui, &profile, &BTreeMap::new(), 0);
        windows
    }

    #[test]
    fn hud_reports_an_unresolved_required_control() {
        let windows = familiar_bar(true, true);
        assert!(
            windows.missing().any(|(asset, path)| {
                asset == "ui/fixture.cslayout" && path == "group_layout_0/btn_attack"
            })
        );
    }

    #[test]
    fn hud_accepts_a_shorter_control_run() {
        let windows = familiar_bar(false, true);
        assert!(
            windows
                .m13_control("familiar_bar", "group_layout_0/area_slot_0")
                .is_some()
        );
        assert!(!windows.missing().any(|(asset, _)| asset == "ui/fixture.cslayout"));
    }
}
