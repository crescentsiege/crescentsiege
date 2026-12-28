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
    /// The entries of `missing` whose control was found with the wrong kind (HUD-008, HLP-001).
    wrong_kind: BTreeSet<(String, String, String)>,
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
                // The entry set shared with the viewer's HUD preview (ENG-160, Q-2220).
                if role.shown_on_entry() && self.has_layout(windows, role) {
                    // In role order, so a later window draws over an earlier one (UIS-024, Q-1778).
                    windows.show_silently(id);
                }
            }
        }
        created.extend(self.m10.register(windows, &profile.front_data().windows, nation));
        created.extend(self.m11.register(windows, profile, nation));
        created.extend(self.m12.register(windows, profile, nation));
        created.extend(self.m13.register(windows, profile, nation));
        created
    }

    /// Layout assets or registry roles and controls reported `missing`: unresolved, and not found with the wrong
    /// kind ([Self::wrong_kind] lists those).
    pub fn missing(&self) -> impl Iterator<Item = (&str, &str)> {
        self.missing
            .difference(&self.wrong_kind)
            .map(|(_, layout, control)| (layout.as_str(), control.as_str()))
    }

    /// Layout assets and controls reported `wrong kind`: found, but of another kind than the binding needs, so they
    /// are unresolved (HUD-008, HLP-001).
    pub fn wrong_kind(&self) -> impl Iterator<Item = (&str, &str)> {
        self.wrong_kind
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

    /// Shows a window its behaviour's state keeps open, unless hide-all hid it and the HUD is still hidden
    /// (UIS-023): a behaviour that opens it for a new reason uses [Self::show] instead.
    pub fn show_managed(&self, windows: &mut WindowManager, role: WindowRole) {
        if let Some(id) = self.id(role).filter(|_| self.has_layout(windows, role)) {
            windows.show_managed(id);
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
            let layout = window.layout_asset().unwrap_or(role.name());
            for (path, of_wrong_kind) in bindings.unresolved_required() {
                if of_wrong_kind {
                    report_wrong_kind(&mut self.missing, &mut self.wrong_kind, role.name(), layout, path);
                } else {
                    self.warn(role.name(), layout, path);
                }
            }
        }
        self.diagnose_skills(windows, profile, tables.get("skill_trees"), class);
        let missing = &mut self.missing;
        self.m11.diagnose(windows, profile, |window, layout, control| {
            warn(missing, window, layout, control);
        });
        let wrong_kind = &mut self.wrong_kind;
        self.m10.diagnose(
            windows,
            profile,
            tables.get("world_map_pages"),
            |window, layout, control, of_wrong_kind| {
                if of_wrong_kind {
                    report_wrong_kind(missing, wrong_kind, window, layout, control);
                } else {
                    warn(missing, window, layout, control);
                }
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
            // The skill window's bindings replace the role's control reports, `missing` and `wrong kind` alike.
            let other_report =
                |(name, _, path): &(String, String, String)| name != role.name() || path.is_empty();
            self.missing.retain(other_report);
            self.wrong_kind.retain(other_report);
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

/// HUD-008 and HLP-001: a control found with another kind than its binding needs is unresolved, and the report says
/// `wrong kind` rather than `missing`.
fn report_wrong_kind(
    missing: &mut BTreeSet<(String, String, String)>,
    wrong_kind: &mut BTreeSet<(String, String, String)>,
    window: &str,
    layout: &str,
    control: &str,
) {
    let key = (window.to_owned(), layout.to_owned(), control.to_owned());
    missing.insert(key.clone());
    if wrong_kind.insert(key) {
        tracing::warn!(window, layout, control, "HUD control has the wrong kind");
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

    /// The control at `path` whatever its kind; the caller checks the kind it needs (UIS-035A).
    pub(crate) fn find_any(&self, tree: &UiTree, path: &str) -> Option<NodeId> {
        self.0.find_kind(&BindingTree(tree), path, |_| true)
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

/// Writes `label` into every text below the button `id`, those under its state pictures too, and none below a
/// nested button. The one caption writer of the journal, dialogue, player menu (CSC-101, Q-2500) and item windows
/// (IXC-044, IXC-021). Anything but a button is left alone.
pub(crate) fn set_button_labels(tree: &mut UiTree, id: NodeId, label: &str) {
    let Some(node) = tree.node(id) else { return };
    if !matches!(node.kind, NodeKind::Button { .. }) {
        return;
    }
    // A label may sit under the button's state images (one text and its shadow per state), so caption every text
    // node below the button, stopping at nested buttons.
    let mut pending = node.children().to_vec();
    while let Some(child) = pending.pop() {
        let Some(node) = tree.node_mut(child) else {
            continue;
        };
        match node.kind {
            NodeKind::Text(_) => node.text = Some(label.to_owned()),
            NodeKind::Button { .. } => {}
            _ => pending.extend(node.children().iter().copied()),
        }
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
                    "name='binding-test'\nversion='1.0.0'\nprofile_api='3.0'\n",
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

    // GST-012, NQP-001, HUD-007: a journal role mapped only through `profile/ui/screens.toml` resolves at that path,
    // so the missing control report leaves it out; a mapped path the layout lacks is still reported.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn gst_012_a_helper_role_mapped_in_screens_is_resolved_and_not_reported() {
        let registry = "[helper]\nlayout='ui/journal.cslayout'\n";
        let layout = "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,80,80]\n\
                      [[root.children]]\nid='fixture_group'\nkind='window'\nrect=[0,0,80,80]\n\
                      [[root.children.children]]\nid='fixture_rows'\nkind='tree'\nrect=[0,0,40,40]\n";
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='binding-test'\nversion='1.0.0'\nprofile_api='3.0'\n",
                )
                .with(registry::ASSET_ID, registry)
                .with(
                    cs_profile::engine::front::SCREENS_FILE,
                    "[helper]\ntree_help='fixture_group/fixture_rows'\ntxt_back='fixture_group/fixture_gone'\n",
                ),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [100, 100],
            Default::default(),
        )
        .unwrap();
        ui.insert_layout(
            "ui/journal.cslayout".into(),
            layout::read(layout.as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.create(&mut ui, &profile, 1);
        windows.diagnose(&ui, &profile, &BTreeMap::new(), 0);
        let missing: BTreeSet<_> = windows
            .missing()
            .filter(|(asset, _)| *asset == "ui/journal.cslayout")
            .map(|(_, path)| path)
            .collect();
        assert!(!missing.contains("tree_help"), "{missing:?}");
        assert!(
            missing.contains("txt_back") && missing.contains("txt_talk"),
            "{missing:?}"
        );
        let tree = &ui.window(ui.named_window("helper").unwrap()).unwrap().tree;
        assert_eq!(
            windows.m10_control("helper", "tree_help"),
            tree.find(["fixture_group", "fixture_rows"])
        );
        assert_eq!(windows.m10_control("helper", "txt_back"), None);
    }

    /// Collects the messages of the events logged while it is the default subscriber.
    struct Messages(std::sync::Mutex<Vec<String>>);

    struct Message(String);

    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0.push_str(&format!("{value:?}"));
            }
        }
    }

    impl tracing::Subscriber for Messages {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut message = Message(String::new());
            event.record(&mut message);
            if let Ok(mut messages) = self.0.lock() {
                messages.push(message.0);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    // HLP-001 and HUD-008 (Q-1672): a journal control of another kind than its role, found by its canonical ID or
    // through `profile/ui/screens.toml`, is not bound and is reported `wrong kind` rather than `missing`; a control
    // of the right kind binds.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn hlp_001_a_wrong_kind_helper_control_is_unresolved_and_reported_wrong_kind() {
        // The `wrong kind` warning is shared with other tests (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::hlp_001_a_wrong_kind_helper_control_is_unresolved_and_reported_wrong_kind"
        )) {
            return;
        }
        let registry = "[helper]\nlayout='ui/journal.cslayout'\n";
        let layout = "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,80,80]\n\
                      [[root.children]]\nid='txt_talk'\nkind='button'\nrect=[0,0,40,10]\n\
                      [[root.children]]\nid='tree_list'\nkind='tree'\nrect=[0,10,40,40]\n\
                      [[root.children]]\nid='fixture_back'\nkind='button'\nrect=[0,40,40,50]\n";
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='binding-test'\nversion='1.0.0'\nprofile_api='3.0'\n",
                )
                .with(registry::ASSET_ID, registry)
                .with(
                    cs_profile::engine::front::SCREENS_FILE,
                    "[helper]\ntxt_back='fixture_back'\n",
                ),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [100, 100],
            Default::default(),
        )
        .unwrap();
        ui.insert_layout(
            "ui/journal.cslayout".into(),
            layout::read(layout.as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.create(&mut ui, &profile, 1);
        let messages = std::sync::Arc::new(Messages(std::sync::Mutex::new(Vec::new())));
        tracing::subscriber::with_default(messages.clone(), || {
            windows.diagnose(&ui, &profile, &BTreeMap::new(), 0);
        });
        let journal = |entries: Vec<(&str, &str)>| -> BTreeSet<String> {
            entries
                .into_iter()
                .filter(|(asset, _)| *asset == "ui/journal.cslayout")
                .map(|(_, path)| path.to_owned())
                .collect()
        };
        let wrong_kind = journal(windows.wrong_kind().collect());
        let missing = journal(windows.missing().collect());
        assert_eq!(
            wrong_kind,
            BTreeSet::from(["txt_back".to_owned(), "txt_talk".to_owned()])
        );
        assert!(
            !missing.contains("txt_talk") && !missing.contains("txt_back"),
            "{missing:?}"
        );
        assert!(missing.contains("txt_default"), "{missing:?}");
        let messages = messages.0.lock().unwrap().clone();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.as_str() == "HUD control has the wrong kind")
                .count(),
            2,
            "{messages:#?}"
        );

        let tree = &ui.window(ui.named_window("helper").unwrap()).unwrap().tree;
        assert_eq!(windows.m10_control("helper", "txt_talk"), None);
        assert_eq!(windows.m10_control("helper", "txt_back"), None);
        assert_eq!(
            windows.m10_control("helper", "tree_list"),
            tree.find(["tree_list"])
        );
        assert_eq!(
            crate::m10::resolve_control_for_nation(&profile, tree, "helper", "txt_talk", 1),
            None
        );
        assert_eq!(
            crate::m10::resolve_control_for_nation(&profile, tree, "helper", "txt_back", 1),
            None
        );
        assert_eq!(
            crate::m10::resolve_control_for_nation(&profile, tree, "helper", "tree_list", 1),
            tree.find(["tree_list"])
        );
    }

    // HUD-002 and HUD-008 (Q-1672): a HUD window control the search path has only with another kind than its
    // binding is not bound and is reported `wrong kind` rather than `missing`; a control of the right kind later on
    // the path binds and is not reported.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn hud_008_a_wrong_kind_hud_control_is_unresolved_and_reported_wrong_kind() {
        // The `wrong kind` warning is shared with other tests (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::hud_008_a_wrong_kind_hud_control_is_unresolved_and_reported_wrong_kind"
        )) {
            return;
        }
        let registry = "[hp_bar]\nlayout='ui/vitals.cslayout'\n";
        let layout = "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,80,80]\n\
                      [[root.children]]\nid='Progress_HP'\nkind='text'\nrect=[0,0,40,10]\n\
                      font={role='ui',size=12}\n\
                      [[root.children]]\nid='Text_HP'\nkind='button'\nrect=[0,10,40,20]\n\
                      [[root.children]]\nid='group_minimap'\nkind='window'\nrect=[0,20,80,80]\n\
                      [[root.children.children]]\nid='Text_HP'\nkind='text'\nrect=[0,0,40,10]\n\
                      font={role='ui',size=12}\n";
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='binding-test'\nversion='1.0.0'\nprofile_api='3.0'\n",
                )
                .with(registry::ASSET_ID, registry),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [100, 100],
            Default::default(),
        )
        .unwrap();
        ui.insert_layout(
            "ui/vitals.cslayout".into(),
            layout::read(layout.as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.create(&mut ui, &profile, 1);
        let messages = std::sync::Arc::new(Messages(std::sync::Mutex::new(Vec::new())));
        tracing::subscriber::with_default(messages.clone(), || {
            windows.diagnose(&ui, &profile, &BTreeMap::new(), 0);
        });
        let vitals = |entries: Vec<(&str, &str)>| -> BTreeSet<String> {
            entries
                .into_iter()
                .filter(|(asset, _)| *asset == "ui/vitals.cslayout")
                .map(|(_, path)| path.to_owned())
                .collect()
        };
        let wrong_kind = vitals(windows.wrong_kind().collect());
        let missing = vitals(windows.missing().collect());
        assert_eq!(wrong_kind, BTreeSet::from(["Progress_HP".to_owned()]));
        assert!(
            !missing.contains("Progress_HP") && !missing.contains("Text_HP"),
            "{missing:?}"
        );
        assert!(missing.contains("Text_MSP"), "{missing:?}");
        let messages = messages.0.lock().unwrap().clone();
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.as_str() == "HUD control has the wrong kind")
                .count(),
            1,
            "{messages:#?}"
        );

        let tree = windows.tree(&ui, WindowRole::HpBar).unwrap();
        let lookup = Lookup::new(&profile, WindowRole::HpBar, tree, None);
        assert_eq!(lookup.find(tree, "Progress_HP"), None);
        assert_eq!(
            lookup.find(tree, "Text_HP"),
            tree.find(["group_minimap", "Text_HP"])
        );
    }

    // HUD-008, Q-1672: a skill window's bindings replace every control report of its role, so diagnosing the skill
    // windows again (another class) drops the role's earlier `wrong kind` reports with its `missing` ones; the
    // window's own entry and other windows' reports stay.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn hud_008_skill_window_diagnosis_drops_the_roles_earlier_wrong_kind_reports() {
        let registry = "[skills]\nlayout='ui/skill-test.cslayout'\n[hp_bar]\nlayout='ui/vitals.cslayout'\n";
        let layout = "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,80,80]\n";
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='binding-test'\nversion='1.0.0'\nprofile_api='3.0'\n",
                )
                .with(registry::ASSET_ID, registry),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [100, 100],
            Default::default(),
        )
        .unwrap();
        for asset in ["ui/skill-test.cslayout", "ui/vitals.cslayout"] {
            ui.insert_layout(asset.into(), layout::read(layout.as_bytes()).unwrap());
        }
        let mut windows = Windows::default();
        windows.create(&mut ui, &profile, 1);
        // The reports are entered as `report_wrong_kind` and `warn` enter them, without logging: a test that logs
        // from their call sites without a subscriber could hide those lines from the tests that read them.
        let report = |window: WindowRole, layout: &str, control: &str| {
            (window.name().to_owned(), layout.to_owned(), control.to_owned())
        };
        for key in [
            report(WindowRole::Skills, "ui/skill-test.cslayout", "fixture_stale_kind"),
            report(WindowRole::HpBar, "ui/vitals.cslayout", "Progress_HP"),
        ] {
            windows.missing.insert(key.clone());
            windows.wrong_kind.insert(key);
        }
        windows
            .missing
            .insert(report(WindowRole::Skills, "ui/skill-test.cslayout", ""));
        windows.diagnose_skills(&ui, &profile, None, 1);
        let wrong_kind: BTreeSet<_> = windows.wrong_kind().collect();
        assert_eq!(
            wrong_kind,
            BTreeSet::from([("ui/vitals.cslayout", "Progress_HP")])
        );
        let missing: BTreeSet<_> = windows.missing().collect();
        assert!(missing.contains(&("ui/skill-test.cslayout", "")), "{missing:?}");
        assert!(
            !missing.contains(&("ui/skill-test.cslayout", "fixture_stale_kind")),
            "{missing:?}"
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

    /// A button whose state images each hold a caption and its shadow, as converted pop-up buttons do, and a nested
    /// button whose own label must stay.
    const LAYOUT: &str = r#"format = 1
design_size = [100, 40]

[root]
kind = "window"
id = ""
rect = [0, 0, 100, 40]

[[root.children]]
kind = "button"
mode = "push"
id = "btn_1"
rect = [0, 0, 100, 20]

[[root.children.children]]
kind = "image"
texture = "ui/state.ktx2"
uv = [0.0, 0.0, 100.0, 20.0]
id = ""
rect = [0, 0, 100, 20]

[[root.children.children.children]]
kind = "text"
id = ""
rect = [2, 2, 98, 18]
font = { role = "ui", size = 10.0 }
text = { literal = "placeholder" }

[[root.children.children.children]]
kind = "text"
id = ""
rect = [1, 1, 97, 17]
font = { role = "ui", size = 10.0 }
text = { literal = "placeholder" }

[[root.children.children]]
kind = "button"
mode = "push"
id = "inner"
rect = [0, 0, 10, 10]

[[root.children.children.children]]
kind = "text"
id = ""
rect = [0, 0, 10, 10]
font = { role = "ui", size = 10.0 }
text = { literal = "inner" }
"#;

    #[test]
    fn button_labels_reach_texts_under_state_images_but_not_nested_buttons() {
        let layout = cs_formats::layout::read(LAYOUT.as_bytes()).unwrap();
        let mut tree = UiTree::new(&layout.root, cs_ui::placement::UiScale::default());
        let button = tree.find(["btn_1"]).unwrap();
        set_button_labels(&mut tree, button, "Yes");
        let image = tree.node(button).unwrap().children()[0];
        for text in tree.node(image).unwrap().children().to_vec() {
            assert_eq!(tree.node(text).unwrap().text.as_deref(), Some("Yes"));
        }
        let inner = tree.find(["btn_1", "inner"]).unwrap();
        let label = tree.node(inner).unwrap().children()[0];
        assert_ne!(tree.node(label).unwrap().text.as_deref(), Some("Yes"));
    }
}
