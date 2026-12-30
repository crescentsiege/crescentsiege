//! Window control bindings for TST-041 and TST-042 (Q-1242, Q-1243).
//!
//! [WindowTable] indexes one entry per window name. Each entry has canonical
//! control paths, an expected [Kind], and a [Requirement].
//! A [Binding] can be a literal or have decimal half-open ranges and a nation
//! placeholder, for example `panel_{0..8}/area_slot_{0..4}` or `nation_image_{nation}`.
//! HUD-007 checks empty mappings first, then hide-only and profile-gated
//! controls, explicit mappings, table marks, profile entries and fixed
//! ranges, with required as the default. A run stops at the first absent
//! index. Only its start can be unresolved, and element children are checked
//! only for found indices. Optional marks carry the spec rule for a warning.
//!
//! The public [expand] signature is
//! `expand(&Profile, &str, u32, &LayoutNode, &BTreeMap<String, Table>) -> Expanded<Vec<usize>>`.
//! Pass the window name, nation, and root of one applicable layout variant.
//! [ExpandedBinding] contains the canonical path and the resolved child indices,
//! including when the profile remaps the path. A missing node means the path
//! or kind failed to resolve. An explicit empty remap disables a binding.
//! Reuse a [WindowTable] to check several windows or variants.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{LayoutNode, NodeKind},
    table::Table,
};

use crate::{Profile, ProfileValue};

pub mod companion;
pub mod foundation;
pub mod hud;
pub mod social;
pub mod world;

/// UIS-035A (Q-2408): every window's bindings the engine reads as a list (HUD, NPC and quest, social, world and
/// companion windows), by window. Each may be bound to rows of controls by `hud.windows.<window>.rows`.
pub fn list_bindings() -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let mut windows: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for (window, binding) in hud::list_bindings()
        .chain(foundation::list_bindings())
        .chain(social::list_bindings())
        .chain(world::list_bindings())
        .chain(companion::list_bindings())
    {
        windows.entry(window).or_default().insert(binding);
    }
    windows
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Requirement {
    Required,
    Optional {
        rule: &'static str,
    },
    Run,
    /// Resolved for visibility changes. Absence carries no diagnostic.
    HideOnly,
}

impl Requirement {
    pub const fn rule(self) -> Option<&'static str> {
        match self {
            Self::Optional { rule } => Some(rule),
            _ => None,
        }
    }

    pub const fn is_error(self) -> bool {
        matches!(self, Self::Required | Self::Run)
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Any,
    Area,
    Button,
    ButtonOrImage,
    Entry,
    Image,
    List,
    Progress,
    Scrollbar,
    SliderOrScrollbar,
    Static,
    Text,
    TextOrList,
    TextOrButton,
    Tree,
    Window,
    WindowOrArea,
}

impl Kind {
    pub fn matches(self, node: &NodeKind) -> bool {
        matches!(
            (self, node),
            (Self::Any, _)
                | (Self::Area | Self::WindowOrArea, NodeKind::Area { .. })
                | (
                    Self::Button | Self::TextOrButton | Self::ButtonOrImage,
                    NodeKind::Button { .. }
                )
                | (Self::Entry, NodeKind::Entry(_))
                | (Self::Image | Self::ButtonOrImage, NodeKind::Image { .. })
                | (Self::List | Self::TextOrList, NodeKind::List { .. })
                | (Self::Progress, NodeKind::Progress { .. })
                | (
                    Self::Scrollbar | Self::SliderOrScrollbar,
                    NodeKind::Scrollbar { .. }
                )
                | (Self::SliderOrScrollbar, NodeKind::Slider { .. })
                | (Self::Static, NodeKind::Static)
                | (
                    Self::Text | Self::TextOrList | Self::TextOrButton,
                    NodeKind::Text(_)
                )
                | (Self::Tree, NodeKind::Tree)
                | (Self::Window | Self::WindowOrArea, NodeKind::Window { .. })
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding<'a> {
    pub pattern: &'a str,
    pub kind: Kind,
    pub requirement: Requirement,
}

impl<'a> Binding<'a> {
    pub const fn new(pattern: &'a str, kind: Kind, requirement: Requirement) -> Self {
        Self {
            pattern,
            kind,
            requirement,
        }
    }

    /// Expand a binding against a presence test. Runs are contiguous at each
    /// range in the pattern, including when a path has multiple ranges.
    pub fn paths(self, nation: u32, mut present: impl FnMut(&str) -> bool) -> Vec<String> {
        let mut paths = Vec::new();
        let pattern = self.pattern.replace("{nation}", &nation.to_string());
        expand_pattern(&pattern, self.requirement, &mut present, &mut paths, true);
        paths
    }
    /// Include explicitly mapped indices even after the layout-sized part of a run ends.
    pub(in crate::engine) fn paths_with_mappings<'key>(
        self,
        nation: u32,
        present: impl FnMut(&str) -> bool,
        keys: impl Iterator<Item = &'key str>,
    ) -> Vec<String> {
        let mut paths = self.paths(nation, present);
        if self.requirement != Requirement::Run {
            return paths;
        }
        let pattern = self
            .pattern
            .replace("{nation}", &nation.to_string())
            .to_ascii_lowercase();
        let Some((prefix, range_and_suffix)) = pattern.split_once('{') else {
            return paths;
        };
        let Some((range, suffix)) = range_and_suffix.split_once('}') else {
            return paths;
        };
        let Some((first, last)) = range.split_once("..") else {
            return paths;
        };
        let width = if first.starts_with('0') { first.len() } else { 0 };
        let (Ok(first), Ok(last)) = (first.parse::<u32>(), last.parse::<u32>()) else {
            return paths;
        };
        let leaf = prefix.rsplit('/').next().unwrap_or(prefix);
        for key in keys {
            let key = key.to_ascii_lowercase();
            let Some(index) = key
                .strip_prefix(if key.contains('/') { prefix } else { leaf })
                .and_then(|rest| rest.strip_suffix(suffix))
                .and_then(|index| index.parse::<u32>().ok())
            else {
                continue;
            };
            if (first..last).contains(&index) {
                let path = format!("{prefix}{index:0width$}{suffix}");
                if (key == path || path.rsplit('/').next() == Some(key.as_str())) && !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        paths
    }
}

fn expand_pattern(
    pattern: &str,
    requirement: Requirement,
    present: &mut impl FnMut(&str) -> bool,
    paths: &mut Vec<String>,
    first: bool,
) -> bool {
    let range = pattern.split_once('{').and_then(|(prefix, rest)| {
        let (range, suffix) = rest.split_once('}')?;
        let (first, end) = range.split_once("..")?;
        let width = if first.starts_with('0') && first.len() > 1 {
            first.len()
        } else {
            0
        };
        Some((
            prefix,
            first.parse::<u32>().ok()?..end.parse::<u32>().ok()?,
            suffix,
            width,
        ))
    });
    if let Some((prefix, range, suffix, width)) = range {
        let mut found = false;
        for index in range {
            let concrete = format!("{prefix}{index:0width$}{suffix}");
            let matched = expand_pattern(&concrete, requirement, present, paths, first && !found);
            if !matched && requirement == Requirement::Run {
                break;
            }
            found |= matched;
        }
        found
    } else if requirement != Requirement::Run || present(pattern) {
        paths.push(pattern.to_owned());
        true
    } else {
        if first {
            paths.push(pattern.to_owned());
        }
        false
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExpandedBinding<Id> {
    pub path: String,
    pub kind: Kind,
    pub requirement: Requirement,
    pub node: Option<Id>,
    /// HUD-007 rule 3: the profile setting under which a rule uses this control, worded to follow "when". Such a
    /// binding is bound only while its setting selects it, so a binding carrying one is always selected; LAY-060
    /// names the setting.
    pub setting: Option<&'static str>,
    /// HUD-008 and HLP-001: the lookup found a control but of another kind than `kind`, so `node` is `None` and the
    /// report says `wrong kind` rather than `missing`.
    pub wrong_kind: bool,
}

#[derive(Debug)]
pub struct Expanded<Id> {
    pub bindings: Vec<ExpandedBinding<Id>>,
}

impl<Id: Copy> Expanded<Id> {
    pub fn controls(&self) -> BTreeMap<String, Id> {
        self.bindings
            .iter()
            .filter_map(|entry| Some((entry.path.clone(), entry.node?)))
            .collect()
    }
}

impl<Id> Expanded<Id> {
    pub fn missing_required(&self) -> impl Iterator<Item = &str> {
        self.bindings.iter().filter_map(|entry| {
            (entry.requirement.is_error() && entry.node.is_none()).then_some(entry.path.as_str())
        })
    }

    /// The unresolved `required` and `run` bindings, each with whether its control was found with the wrong kind
    /// (HUD-008, HLP-001): reports say `wrong kind` for those and `missing` for the rest.
    pub fn unresolved_required(&self) -> impl Iterator<Item = (&str, bool)> {
        self.bindings.iter().filter_map(|entry| {
            (entry.requirement.is_error() && entry.node.is_none())
                .then_some((entry.path.as_str(), entry.wrong_kind))
        })
    }

    /// Missing controls that TST-041 can report with their spec citation.
    pub fn missing_optional(&self) -> impl Iterator<Item = (&str, &'static str)> {
        self.bindings.iter().filter_map(|entry| {
            entry
                .node
                .is_none()
                .then_some((entry.path.as_str(), entry.requirement.rule()?))
        })
    }
}

impl<Id> Default for Expanded<Id> {
    fn default() -> Self {
        Self { bindings: Vec::new() }
    }
}

impl<Id> Expanded<Id> {
    pub(in crate::engine) fn push(
        &mut self,
        path: impl Into<String>,
        kind: Kind,
        requirement: Requirement,
        node: Option<Id>,
    ) {
        self.bindings.push(ExpandedBinding {
            path: path.into(),
            kind,
            requirement,
            node,
            setting: None,
            wrong_kind: false,
        });
    }

    /// Pushes a binding whose lookup found `found`, bound as `node`: a control found but not bound has the wrong
    /// kind (HUD-008, HLP-001).
    pub(in crate::engine) fn push_found(
        &mut self,
        path: impl Into<String>,
        kind: Kind,
        requirement: Requirement,
        found: bool,
        node: Option<Id>,
    ) {
        let wrong_kind = found && node.is_none();
        self.push(path, kind, requirement, node);
        if let Some(entry) = self.bindings.last_mut() {
            entry.wrong_kind = wrong_kind;
        }
    }

    /// Marks the bindings of `path` as used only under `setting` (HUD-007 rule 3).
    pub(in crate::engine) fn gate(&mut self, path: &str, setting: &'static str) {
        for entry in self.bindings.iter_mut().filter(|entry| entry.path == path) {
            entry.setting = Some(setting);
        }
    }

    pub(in crate::engine) fn apply_mappings<'a>(&mut self, mapped: impl Fn(&str) -> Option<&'a str>) {
        self.bindings.retain_mut(|entry| {
            let Some(requirement) = binding_mark(&entry.path, entry.requirement, &mapped) else {
                return false;
            };
            entry.requirement = requirement;
            requirement != Requirement::HideOnly || entry.node.is_some()
        });
    }
}

/// The effective ID mapping is applied before the table mark.
pub(in crate::engine) fn binding_mark<'a>(
    path: &str,
    mark: Requirement,
    mapped: &impl Fn(&str) -> Option<&'a str>,
) -> Option<Requirement> {
    let mut steps = path.split('/').peekable();
    let mapped_control = mapped(path).or_else(|| path.rsplit_once('/').and_then(|(_, leaf)| mapped(leaf)));
    if mapped_control == Some("") {
        return None;
    }
    if mapped(path).is_none() && !mapped_control.is_some_and(|id| id.contains('/')) {
        while let Some(step) = steps.next() {
            if steps.peek().is_some() && mapped(step) == Some("") {
                return None;
            }
        }
    }
    Some(if mapped_control.is_some() && mark != Requirement::HideOnly {
        Requirement::Required
    } else {
        mark
    })
}

pub(in crate::engine) fn mapped_id(value: &ProfileValue, nation: u32) -> Option<&str> {
    use foundation::{field, profile_str};
    match value {
        ProfileValue::Record(_) => field(value, &nation.to_string()).and_then(profile_str),
        _ => profile_str(value),
    }
}

pub(in crate::engine) fn id_mapping<'a>(
    ids: Option<&'a ProfileValue>,
    path: &str,
    nation: u32,
) -> Option<&'a str> {
    let Some(ProfileValue::Record(ids)) = ids else {
        return None;
    };
    ids.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(path))
        .and_then(|(_, value)| mapped_id(value, nation))
}

/// Whether `ids` has an entry for `path`, whatever its value: a per-nation table without the nation's entry still
/// decides, giving the canonical ID (HUD-002).
pub(in crate::engine) fn has_id_entry(ids: Option<&ProfileValue>, path: &str) -> bool {
    matches!(ids, Some(ProfileValue::Record(ids)) if ids.keys().any(|key| key.eq_ignore_ascii_case(path)))
}

fn mapping_keys(ids: Option<&ProfileValue>, nation: u32) -> impl Iterator<Item = &str> {
    let Some(ProfileValue::Record(ids)) = ids else {
        return None.into_iter().flatten();
    };
    Some(
        ids.iter()
            .filter_map(move |(key, value)| mapped_id(value, nation).map(|_| key.as_str())),
    )
    .into_iter()
    .flatten()
}

/// Read-only view shared by authored layouts and live client trees.
pub trait Tree {
    type Id: Copy;

    fn root(&self) -> Option<Self::Id>;
    fn node(&self, id: Self::Id) -> Option<Node<'_, Self::Id>>;

    fn find_from(&self, root: Self::Id, ids: impl IntoIterator<Item = impl AsRef<str>>) -> Option<Self::Id> {
        ids.into_iter().try_fold(root, |parent, id| {
            let id = id.as_ref();
            let lowercase = (!id.is_ascii()).then(|| id.to_lowercase());
            let key = lowercase.as_deref().unwrap_or(id);
            self.node(parent)?
                .children()
                .iter()
                .rev()
                .copied()
                .find(|&child| {
                    self.node(child).is_some_and(|node| {
                        if node.control_id.is_ascii() {
                            node.control_id.eq_ignore_ascii_case(key)
                        } else {
                            node.control_id.to_lowercase().eq_ignore_ascii_case(key)
                        }
                    })
                })
        })
    }

    fn find(&self, ids: impl IntoIterator<Item = impl AsRef<str>>) -> Option<Self::Id> {
        self.find_from(self.root()?, ids)
    }
}

#[derive(Debug)]
pub struct Node<'a, Id> {
    pub control_id: &'a str,
    pub kind: &'a NodeKind,
    pub children: &'a [Id],
}

impl<'a, Id> Node<'a, Id> {
    fn children(&self) -> &'a [Id] {
        self.children
    }
}

pub fn child_path<T: Tree>(
    tree: &T,
    mut parent: T::Id,
    path: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<T::Id> {
    let mut steps = path.split('/').peekable();
    while let Some(step) = steps.next() {
        if step.is_empty() {
            return None;
        }
        let last = steps.peek().is_none();
        parent = tree
            .node(parent)?
            .children()
            .iter()
            .rev()
            .copied()
            .find(|&child| {
                tree.node(child).is_some_and(|node| {
                    let matches_id = if node.control_id.is_ascii() && step.is_ascii() {
                        node.control_id.eq_ignore_ascii_case(step)
                    } else {
                        node.control_id.to_lowercase() == step.to_lowercase()
                    };
                    matches_id && (!last || kind(node.kind))
                })
            })?;
    }
    Some(parent)
}

fn find_control<'a, T: Tree>(
    tree: &T,
    groups: impl IntoIterator<Item = T::Id>,
    path: impl IntoIterator<Item = &'a str> + Clone,
) -> Option<T::Id> {
    groups
        .into_iter()
        .find_map(|group| tree.find_from(group, path.clone()))
}

struct LayoutTree<'a> {
    nodes: Vec<(&'a LayoutNode, Vec<usize>, Vec<usize>)>,
}

impl<'a> LayoutTree<'a> {
    fn new(root: &'a LayoutNode) -> Self {
        let mut tree = Self { nodes: Vec::new() };
        tree.insert(root, Vec::new());
        tree
    }

    fn insert(&mut self, node: &'a LayoutNode, path: Vec<usize>) -> usize {
        let id = self.nodes.len();
        self.nodes.push((node, Vec::new(), path.clone()));
        let children = node
            .children
            .iter()
            .enumerate()
            .map(|(index, child)| self.insert(child, path.iter().copied().chain([index]).collect()))
            .collect();
        if let Some((_, stored, _)) = self.nodes.get_mut(id) {
            *stored = children;
        }
        id
    }
}

impl Tree for LayoutTree<'_> {
    type Id = usize;

    fn root(&self) -> Option<usize> {
        Some(0)
    }

    fn node(&self, id: usize) -> Option<Node<'_, usize>> {
        let (node, children, _) = self.nodes.get(id)?;
        Some(Node {
            control_id: &node.id,
            kind: &node.kind,
            children,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Source {
    Hud(crate::engine::hud::WindowRole),
    Foundation,
    Social,
    World,
    Companion,
    Items,
    MessageBox,
}

/// An index with one entry per window. Profile-named windows and table-driven
/// controls use the effective profile and tables passed here.
#[derive(Debug)]
pub struct WindowTable<'a> {
    profile: &'a Profile,
    tables: &'a BTreeMap<String, Table>,
    items: crate::engine::items_ui::layouts::Layouts,
    windows: BTreeMap<String, Vec<Source>>,
}

impl<'a> WindowTable<'a> {
    pub fn new(profile: &'a Profile, tables: &'a BTreeMap<String, Table>) -> Self {
        use crate::engine::{hud::WindowRole, items_ui::layouts::Layouts};
        let items = Layouts::new(profile, |name| tables.get(name));
        let mut windows: BTreeMap<String, Vec<Source>> = BTreeMap::new();
        for (name, source) in WindowRole::ALL
            .iter()
            .map(|&role| (role.name(), Source::Hud(role)))
            .chain(
                foundation::window_names(&profile.front_data().windows)
                    .map(|name| (name, Source::Foundation)),
            )
            .chain(social::window_names(profile).map(|name| (name, Source::Social)))
            .chain(world::window_names().map(|name| (name, Source::World)))
            .chain(companion::window_names(profile).map(|name| (name, Source::Companion)))
            .chain([("message_box", Source::MessageBox)])
            .chain(
                items
                    .windows()
                    .into_iter()
                    .filter(|name| *name != "familiar_service")
                    .map(|name| (name, Source::Items)),
            )
            .chain(companion::item_cell_windows(profile).map(|name| (name, Source::Items)))
        {
            windows.entry(name.into()).or_default().push(source);
        }
        Self {
            profile,
            tables,
            items,
            windows,
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.windows.keys().map(String::as_str)
    }

    /// Whether this window uses bindings expanded with the playing character's class.
    pub fn depends_on_class(&self, window: &str) -> bool {
        self.windows.get(window).is_some_and(|sources| {
            sources
                .iter()
                .any(|source| matches!(source, Source::Hud(role) if role.skill_window().is_some()))
        })
    }

    /// Expand one entry against an authored layout variant.
    pub fn expand(&self, window: &str, nation: u32, root: &LayoutNode) -> Expanded<Vec<usize>> {
        self.expand_for_class(window, nation, None, root)
    }

    /// Expand a layout for a particular playing class (TST-041).
    pub fn expand_for_class(
        &self,
        window: &str,
        nation: u32,
        class: Option<u16>,
        root: &LayoutNode,
    ) -> Expanded<Vec<usize>> {
        use crate::engine::skills_ui::layouts;
        let Some(sources) = self.windows.get(window) else {
            return Expanded::default();
        };
        let tree = LayoutTree::new(root);
        let mut bindings = Vec::new();
        for source in sources {
            let live = match source {
                Source::Hud(role) => {
                    if let Some(skill) = role.skill_window() {
                        bindings.extend(
                            layouts::expand(skill, self.profile, root, class, self.tables.get("skill_trees"))
                                .bindings,
                        );
                    }
                    hud::expand_for_nation(&tree, self.profile, *role, nation)
                }
                Source::Foundation => foundation::expand(
                    &tree,
                    self.profile,
                    window,
                    nation,
                    self.tables.get("world_map_pages"),
                ),
                Source::Social => social::expand_for(&tree, self.profile, window, nation),
                Source::World => world::expand(
                    &tree,
                    self.profile,
                    window,
                    nation,
                    self.tables.get("board_sections"),
                ),
                Source::Companion => companion::expand_for(&tree, self.profile, window, nation, self.tables),
                Source::MessageBox => hud::message_box(&tree, self.profile),
                Source::Items => {
                    let items = self.items.resolve(window, root);
                    if window == "status" {
                        // CSC-020: clan tabs first use item bindings, then their root paths.
                        for ([idle, active], page) in social::tab_ids(self.profile)
                            .into_iter()
                            .zip(["clan", "clan_alt"])
                        {
                            // An empty active name binds no active image (Q-1839).
                            let active = (!active.is_empty()).then_some((active, Kind::ButtonOrImage));
                            for (path, kind) in std::iter::once((idle, Kind::Button)).chain(active) {
                                let node = items
                                    .controls
                                    .get(path)
                                    .and_then(|paths| paths.first())
                                    .cloned()
                                    .or_else(|| {
                                        tree.find(path.split('/')).and_then(|id| {
                                            tree.nodes.get(id).map(|(_, _, path)| path.clone())
                                        })
                                    })
                                    .filter(|indices| {
                                        indices
                                            .iter()
                                            .try_fold(root, |parent, &index| parent.children.get(index))
                                            .is_some_and(|node| kind.matches(&node.kind))
                                    });
                                let requirement = if self.profile.front_data().windows.contains_key(page) {
                                    Requirement::Required
                                } else {
                                    Requirement::Optional { rule: "CSC-020" }
                                };
                                bindings.push(ExpandedBinding {
                                    path: path.into(),
                                    kind,
                                    requirement,
                                    node,
                                    setting: None,
                                    wrong_kind: false,
                                });
                            }
                        }
                    }
                    bindings.extend(items.expanded);
                    continue;
                }
            };
            bindings.extend(live.bindings.into_iter().map(|entry| {
                let found = entry.node.is_some();
                let node = entry.node.and_then(|id| {
                    let (node, _, path) = tree.nodes.get(id)?;
                    entry.kind.matches(&node.kind).then(|| path.clone())
                });
                ExpandedBinding {
                    path: entry.path,
                    wrong_kind: entry.wrong_kind || found && node.is_none(),
                    node,
                    kind: entry.kind,
                    requirement: entry.requirement,
                    setting: entry.setting,
                }
            }));
        }
        let mut seen = BTreeSet::new();
        bindings.retain(|entry| {
            seen.insert((
                entry.path.clone(),
                entry.kind,
                entry.requirement,
                entry.node.clone(),
            ))
        });
        Expanded { bindings }
    }
}

/// Expand one window. Reuse a [WindowTable] to check more than one variant.
pub fn expand(
    profile: &Profile,
    window: &str,
    nation: u32,
    root: &LayoutNode,
    tables: &BTreeMap<String, Table>,
) -> Expanded<Vec<usize>> {
    WindowTable::new(profile, tables).expand(window, nation, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySource;

    #[test]
    fn patterns_expand_ranges_nation_runs_and_sparse_paths() {
        use Requirement::{Optional, Required, Run};
        let present = |path: &str| matches!(path, "panel_0/slot_0" | "panel_0/slot_1" | "panel_0/slot_3");
        assert_eq!(
            Binding::new("panel_{0..2}/nation_image_{nation}_{1..3}", Kind::Image, Required)
                .paths(7, |_| false),
            [
                "panel_0/nation_image_7_1",
                "panel_0/nation_image_7_2",
                "panel_1/nation_image_7_1",
                "panel_1/nation_image_7_2",
            ],
        );
        assert_eq!(
            Binding::new("panel_{0..2}/slot_{0..4}", Kind::Area, Run).paths(7, present),
            ["panel_0/slot_0", "panel_0/slot_1"],
        );
        assert_eq!(
            Binding::new(
                "panel_{0..2}/slot_{0..4}",
                Kind::Area,
                Optional { rule: "HUD-007" }
            )
            .paths(7, present),
            [
                "panel_0/slot_0",
                "panel_0/slot_1",
                "panel_0/slot_2",
                "panel_0/slot_3",
                "panel_1/slot_0",
                "panel_1/slot_1",
                "panel_1/slot_2",
                "panel_1/slot_3"
            ],
        );
        assert_eq!(
            Binding::new("button_{00..2}", Kind::Button, Required).paths(0, |_| false),
            ["button_00", "button_01"],
        );
    }
    fn profile(files: &[(&str, &str)], parts: &str) -> Profile {
        profile_with_source(MemorySource::new(), files, parts)
    }

    fn profile_with_source(source: MemorySource, files: &[(&str, &str)], parts: &str) -> Profile {
        use crate::engine::{engine_tables, profile_schema};
        let mut source = source.with(
            crate::MANIFEST_ID,
            format!("name='ui-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=[{parts}]"),
        );
        for &(file, value) in files {
            source.insert(file, value);
        }
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn fixture(children: &str) -> LayoutNode {
        cs_formats::layout::read(
            format!("format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n{children}")
                .as_bytes(),
        )
        .unwrap()
        .root
    }

    fn fixture_control(id: &str, kind: &str) -> String {
        let fields = match kind {
            "text" | "list" | "entry" => "font={role='ui',size=12}\n",
            "area" => "area_kind='fixture'\n",
            _ => "",
        };
        format!("[[root.children]]\nid={id:?}\nkind={kind:?}\nrect=[0,0,10,10]\n{fields}")
    }

    fn written_fixture(children: &str) -> LayoutNode {
        let layout = cs_formats::layout::Layout {
            format: cs_formats::layout::FORMAT_VERSION,
            design_size: [100, 100],
            root: fixture(children),
        };
        let bytes = cs_formats::layout::write(&layout).unwrap();
        cs_formats::layout::read(bytes.as_bytes()).unwrap().root
    }

    fn resolved_path<'a>(result: &'a Expanded<Vec<usize>>, path: &str) -> Option<&'a [usize]> {
        result
            .bindings
            .iter()
            .filter(|entry| entry.path == path)
            .find_map(|entry| entry.node.as_deref())
    }

    fn table(name: &str, rows: &str) -> Table {
        use cs_formats::table::{KeyRef, Lookup, source};
        let registry = crate::engine::engine_tables().unwrap();
        let schema = registry.get(name).unwrap();
        let table = source::compile_with_schema(
            schema,
            "fixture.toml",
            rows.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        Table::from_bytes_expecting(&table.bytes, schema).unwrap()
    }

    #[test]
    fn hud007_prioritizes_empty_hide_only_explicit_and_table_marks() {
        let profile = profile(
            &[(
                "profile/ui/item_extras.toml",
                r#"
[ixc.windows.preview.ids]
btn_close = 'fixture_missing'
btn_prev = ''
btn_store = 'fixture_inactive'
btn_subtab_7 = 'fixture_hidden'
"#,
            )],
            "'item_extras_ui'",
        );
        let root = fixture("");
        let result = expand(&profile, "preview", 1, &root, &BTreeMap::new());
        let binding = |path| result.bindings.iter().find(|entry| entry.path == path);
        assert!(binding("btn_prev").is_none());
        assert!(binding("btn_subtab_7").is_none());
        assert!(binding("btn_store").is_none());
        assert_eq!(binding("btn_close").unwrap().requirement, Requirement::Required);
        assert!(result.missing_required().any(|path| path == "btn_close"));
        assert_eq!(
            binding("btn_subtab_0").unwrap().requirement,
            Requirement::Required
        );
        assert_eq!(binding("area_model").unwrap().requirement, Requirement::Required);

        let unmapped = self::profile(&[], "");
        let result = expand(&unmapped, "preview", 1, &root, &BTreeMap::new());
        assert!(result.bindings.iter().any(|entry| entry.path == "btn_close"
            && entry.node.is_none()
            && entry.requirement.rule() == Some("IXC-027")));
    }

    #[test]
    fn mail_runs_check_the_first_group_and_only_children_of_found_groups() {
        let profile = profile(&[], "");
        let root = fixture(
            r#"
[[root.children]]
id='group_receive_item'
kind='window'
rect=[0,0,80,80]
[[root.children.children]]
id='group_mail00'
kind='window'
rect=[0,0,70,20]
[[root.children.children]]
id='group_mail02'
kind='window'
rect=[0,30,70,50]
"#,
        );
        let result = expand(&profile, "mail", 1, &root, &BTreeMap::new());
        let missing: Vec<_> = result.missing_required().collect();
        assert!(missing.contains(&"group_receive_item/group_mail00/str_subject"));
        assert!(missing.contains(&"group_remove_item/group_remove_mail00"));
        assert!(
            !result
                .bindings
                .iter()
                .any(|entry| entry.path.contains("group_mail01")
                    || entry.path.contains("group_mail02")
                    || entry.path.starts_with("group_remove_item/group_remove_mail00/"))
        );
    }

    #[test]
    fn clan_optional_controls_become_required_when_mapped() {
        let profile = profile(
            &[(
                "profile/social.toml",
                "[social.windows.clan_alt.ids]\nimg_symbol='fixture_emblem'",
            )],
            "'social'",
        );
        let root = fixture("");
        for name in ["clan", "clan_alt"] {
            let result = expand(&profile, name, 1, &root, &BTreeMap::new());
            let missing: Vec<_> = result.missing_required().collect();
            assert!(missing.contains(&"btn_clan_refresh"));
            assert_eq!(missing.len(), if name == "clan" { 16 } else { 17 });
            assert_eq!(missing.contains(&"img_symbol"), name == "clan_alt");
        }
    }

    #[test]
    fn alliance_pages_bind_only_the_buttons_they_have_without_errors() {
        let profile = profile(&[], "");
        let common = [
            ("text_membercount", "text"),
            ("text_knightsname", "text"),
            ("text_knights_duty", "text"),
            ("text_knightsgrade", "text"),
            ("img_symbol", "image"),
            ("list_member", "list"),
            ("list_count", "list"),
            ("btn_refresh", "button"),
            ("btn_union_chat", "button"),
            ("btn_knights_chat", "button"),
            ("btn_knights", "button"),
        ];
        let leader = ["btn_knights_admit", "btn_remove"];
        let member = ["btn_knights_join", "btn_knights_leave"];
        let tables = BTreeMap::new();
        let windows = WindowTable::new(&profile, &tables);
        for (name, present, absent) in [
            ("alliance_leader", leader, member),
            ("alliance_member", member, leader),
        ] {
            let children = common
                .into_iter()
                .chain(present.map(|id| (id, "button")))
                .map(|(id, kind)| fixture_control(id, kind))
                .collect::<String>();
            let result = windows.expand(name, 1, &fixture(&children));
            assert!(result.missing_required().next().is_none());
            assert_eq!(
                result.missing_optional().collect::<Vec<_>>(),
                absent.map(|id| (id, "CSC-001"))
            );
            assert!(present.iter().all(|id| resolved_path(&result, id).is_some()));
        }
    }

    #[test]
    fn friends_block_controls_are_optional_unless_explicitly_mapped() {
        let profile = profile(
            &[(
                "profile/social.toml",
                r#"
[social.windows.friends.ids]
Btn_Block='fixture_missing'
Btn_Unblock=''
"#,
            )],
            "'social'",
        );
        let root = fixture("");
        let result = expand(&profile, "friends", 1, &root, &BTreeMap::new());
        assert!(result.missing_required().any(|path| path == "Btn_Block"));
        assert!(!result.bindings.iter().any(|entry| entry.path == "Btn_Unblock"));
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [("List_Blocked", "CSC-001")]
        );

        let profile = self::profile(&[], "");
        let result = expand(&profile, "friends", 1, &root, &BTreeMap::new());
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [
                ("Btn_Block", "CSC-001"),
                ("Btn_Unblock", "CSC-001"),
                ("List_Blocked", "CSC-001"),
            ]
        );
        assert!(result.missing_required().any(|path| path == "List_Friends"));
    }

    #[test] // UIS-035A (Q-2408): rows of controls stand for a social window's list, whose node is then not needed.
    fn uis_035a_q2408_friends_rows_replace_the_list_node() {
        let profile = profile(
            &[
                (
                    "profile/hud.toml",
                    "windows.friends.rows.List_Friends={rows=[{label='name_0',button='btn_row_0'}],select='img_mark'}",
                ),
                ("profile/social.toml", ""),
            ],
            "'hud','social'",
        );
        let rows = ["name_0", "btn_row_0", "img_mark"];
        let result = expand(&profile, "friends", 1, &fixture(""), &BTreeMap::new());
        let missing: Vec<_> = result.missing_required().collect();
        assert!(!missing.contains(&"List_Friends"), "{missing:?}");
        assert!(rows.iter().all(|path| missing.contains(path)), "{missing:?}");
        let children = fixture_control("name_0", "text")
            + &fixture_control("btn_row_0", "button")
            + &fixture_control("img_mark", "image");
        let result = expand(&profile, "friends", 1, &fixture(&children), &BTreeMap::new());
        assert!(rows.iter().all(|path| resolved_path(&result, path).is_some()));
    }

    #[test] // UIS-035A (Q-2482): a row's marks are controls the friends page needs, of any kind, inside its group.
    fn uis_035a_q2482_friends_row_marks_are_required_controls() {
        let profile = profile(
            &[
                (
                    "profile/hud.toml",
                    "windows.friends.rows.List_Friends={rows=[{label='base_0/name',group='base_0',\
                     marks={online='base_0/icon_on',party='base_0/btn_party',offline=''}}]}",
                ),
                ("profile/social.toml", ""),
            ],
            "'hud','social'",
        );
        let result = expand(&profile, "friends", 1, &fixture(""), &BTreeMap::new());
        let missing: Vec<_> = result.missing_required().collect();
        for path in ["base_0", "base_0/name", "base_0/icon_on", "base_0/btn_party"] {
            assert!(missing.contains(&path), "{path}: {missing:?}");
        }
        // An empty mark path is no mark.
        assert!(!missing.iter().any(|path| path.is_empty()), "{missing:?}");
        let group = "[[root.children]]\nid='base_0'\nkind='window'\nrect=[0,0,10,10]\n\
                     [[root.children.children]]\nid='name'\nkind='text'\nrect=[0,0,10,10]\nfont={role='ui',size=12}\n\
                     [[root.children.children]]\nid='icon_on'\nkind='image'\nrect=[0,0,10,10]\n\
                     [[root.children.children]]\nid='btn_party'\nkind='button'\nrect=[0,0,10,10]\n";
        let result = expand(&profile, "friends", 1, &fixture(group), &BTreeMap::new());
        for path in ["base_0", "base_0/name", "base_0/icon_on", "base_0/btn_party"] {
            assert!(resolved_path(&result, path).is_some(), "{path}");
        }
    }

    // UIS-035A (Q-2578): a list's `below` is a required control of any kind; an empty one is none.
    #[test]
    fn uis_035a_q2578_rows_below_is_a_required_control_of_any_kind() {
        let rows = |below: &str| {
            let hud = format!("windows.friends.rows.List_Friends={{rows=[{{label='t_0'}}],below='{below}'}}");
            profile(
                &[("profile/hud.toml", hud.as_str()), ("profile/social.toml", "")],
                "'hud','social'",
            )
        };
        let bound = rows("base_after");
        let result = expand(&bound, "friends", 1, &fixture(""), &BTreeMap::new());
        let missing: Vec<_> = result.missing_required().collect();
        assert!(missing.contains(&"base_after"), "{missing:?}");
        let unbound = rows("");
        let result = expand(&unbound, "friends", 1, &fixture(""), &BTreeMap::new());
        let missing: Vec<_> = result.missing_required().collect();
        assert!(!missing.iter().any(|path| path.is_empty()), "{missing:?}");
        // Any kind binds: here an image.
        let controls = fixture_control("t_0", "text") + &fixture_control("base_after", "image");
        let result = expand(&bound, "friends", 1, &fixture(&controls), &BTreeMap::new());
        for path in ["t_0", "base_after"] {
            assert!(resolved_path(&result, path).is_some(), "{path}");
        }
    }

    #[test]
    fn name_change_result_cancel_is_optional() {
        let profile = profile(&[], "");
        let children = fixture_control("text_01", "text") + &fixture_control("btn_ok", "button");
        let result = expand(
            &profile,
            "name_change_ok",
            1,
            &fixture(&children),
            &BTreeMap::new(),
        );
        assert!(result.missing_required().next().is_none());
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [("btn_cancel", "CSC-160")]
        );
    }

    #[test]
    fn target_level_is_optional_and_player_level_is_required() {
        let profile = profile(&[], "");
        let root = fixture("");
        let tables = BTreeMap::new();
        let windows = WindowTable::new(&profile, &tables);
        let target = windows.expand("target_bar", 1, &root);
        let player = windows.expand("hp_bar", 1, &root);
        assert!(
            target
                .missing_optional()
                .any(|entry| entry == ("text_level", "HUD-054"))
        );
        assert!(player.missing_required().any(|path| path == "text_level"));
    }

    #[test]
    fn ixc_001_item_extras_controls_resolve_through_search_paths_and_id_maps() {
        let nested = |id: &str, kind: &str| {
            fixture_control(id, kind).replace("[[root.children]]", "[[root.children.children]]")
        };
        let mut children = String::from("[[root.children]]\nid='panel'\nkind='window'\nrect=[0,0,90,90]\n");
        for (id, kind) in [
            ("area_input", "area"),
            ("text_money", "text"),
            ("fixture_accept", "button"),
            ("btn_cancel", "button"),
        ] {
            children.push_str(&nested(id, kind));
        }
        // A control of the wrong kind does not bind.
        children.push_str(&nested("btn_close", "text"));
        let root = fixture(&children);
        let profile = profile(
            &[(
                "profile/ui/item_extras.toml",
                r#"
[ixc.windows.char_seal_items]
search = ['panel']
[ixc.windows.char_seal_items.ids]
btn_ok = 'fixture_accept'
"#,
            )],
            "'item_extras_ui'",
        );
        let result = expand(&profile, "char_seal_items", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "area_input"), Some(&[0, 0][..]));
        assert_eq!(resolved_path(&result, "text_money"), Some(&[0, 1][..]));
        assert_eq!(resolved_path(&result, "btn_ok"), Some(&[0, 2][..]));
        assert_eq!(resolved_path(&result, "btn_cancel"), Some(&[0, 3][..]));
        // LAY-060 lists what is missing.
        assert_eq!(result.missing_required().collect::<Vec<_>>(), ["btn_close"]);

        // Without the search path the root is searched, where none of the panel's controls are.
        let unmapped = self::profile(&[], "");
        let result = expand(&unmapped, "char_seal_items", 1, &root, &BTreeMap::new());
        assert!(resolved_path(&result, "area_input").is_none());
        assert!(result.missing_required().any(|path| path == "btn_ok"));
    }

    #[test]
    fn ixc_003_cells_bind_by_their_declared_kind_and_empty_lists_bind_nothing() {
        let mut children = String::new();
        for (id, kind) in [
            ("cell_a", "area"),
            ("cell_b", "text"),
            ("name_a", "text"),
            ("name_b", "area"),
            ("place_a", "area"),
            ("count_a", "text"),
        ] {
            children.push_str(&fixture_control(id, kind));
        }
        let root = fixture(&children);
        let profile = profile(
            &[(
                "profile/ui/item_extras.toml",
                r#"
[ixc.cells.preview]
entries = ['cell_a', 'cell_b']
entry_names = ['name_a', 'name_b']
entry_texts = []
[ixc.cells.char_seal_info]
places = [{ control = 'place_a', pos = { area = 1, index = 0 } }]
place_counts = [{ control = 'count_a', pos = { area = 1, index = 0 } }]
"#,
            )],
            "'item_extras_ui'",
        );
        let result = expand(&profile, "preview", 1, &root, &BTreeMap::new());
        let binding = |path: &str| result.bindings.iter().find(|entry| entry.path == path).unwrap();
        assert_eq!(binding("cell_a").kind, Kind::Area);
        assert!(binding("cell_a").node.is_some());
        // Entry cells are areas and names are texts, whatever the IDs say.
        assert!(binding("cell_b").node.is_none() && binding("name_b").node.is_none());
        assert_eq!(binding("name_a").kind, Kind::Text);
        assert!(binding("name_a").node.is_some());
        let configured = |result: &Expanded<Vec<usize>>| {
            result
                .bindings
                .iter()
                .filter(|entry| entry.path.starts_with("cell_") || entry.path.starts_with("name_"))
                .count()
        };
        assert_eq!(configured(&result), 4);

        let result = expand(&profile, "char_seal_info", 1, &root, &BTreeMap::new());
        assert!(resolved_path(&result, "place_a").is_some());
        assert!(resolved_path(&result, "count_a").is_some());

        let empty = self::profile(&[], "");
        let result = expand(&empty, "preview", 1, &root, &BTreeMap::new());
        assert_eq!(configured(&result), 0);
    }

    #[test]
    fn seal_code_cancel_follows_cancellable_setting_even_with_a_remap() {
        let tables = BTreeMap::new();
        let root = fixture("");
        let default_profile = profile(&[], "");
        let result = expand(&default_profile, "char_seal", 1, &root, &tables);
        assert!(
            result
                .missing_optional()
                .any(|entry| entry == ("base_code/btn_cancel", "IXC-044"))
        );
        let disabled = profile(
            &[(
                "profile/ui/item_extras.toml",
                r#"
[ixc.seal]
code_cancellable=false
[ixc.windows.char_seal.ids]
btn_cancel='fixture_cancel'
"#,
            )],
            "'item_extras_ui'",
        );
        let result = expand(&disabled, "char_seal", 1, &root, &tables);
        assert!(
            !result
                .bindings
                .iter()
                .any(|entry| entry.path == "base_code/btn_cancel")
        );
        for path in ["base_pick/btn_cancel", "base_release/btn_cancel"] {
            assert!(result.missing_required().any(|missing| missing == path));
        }
    }

    // HUD-007 rule 3, LAY-060: a control a rule uses only under a profile setting is bound only while the setting
    // selects it, and then carries the setting; other controls carry none.
    #[test]
    fn hud_007_setting_gated_controls_carry_their_setting() {
        fn setting<Id>(result: &Expanded<Id>, path: &str) -> BTreeSet<Option<&'static str>> {
            let entries: BTreeSet<_> = result
                .bindings
                .iter()
                .filter(|entry| entry.path == path)
                .map(|entry| entry.setting)
                .collect();
            assert!(!entries.is_empty(), "{path} is not bound");
            entries
        }
        let tables = BTreeMap::new();
        let root = fixture("");

        let helper = profile(
            &[(
                "profile/ui/quests_party.toml",
                "[nqp.helper]\ntabs=[{tab='help',button='fixture_help_tab'}]\npage_view=[]\n",
            )],
            "'quests_party_ui'",
        );
        let result = expand(&helper, "helper", 1, &root, &tables);
        assert_eq!(
            setting(&result, "txt_help"),
            [Some("nqp.helper.page_view does not cover the help lists")].into()
        );
        assert_eq!(setting(&result, "fixture_help_tab"), [None].into());
        assert_eq!(setting(&result, "btn_close"), [None].into());

        let strips = profile(
            &[(
                "profile/wkc.toml",
                "[wkc.strip]\nstyles=['quest','notice']\nfoldable=[]\nfold_carriers=['quest']\n",
            )],
            "'wkc'",
        );
        let tree = LayoutTree::new(&root);
        let quest = foundation::expand(&tree, &strips, "event_strip_quest", 1, None);
        for path in ["btn_fold", "btn_unfold"] {
            assert_eq!(
                setting(&quest, path),
                [Some(
                    "wkc.strip.foldable or wkc.strip.fold_carriers lists the strip's style"
                )]
                .into()
            );
        }
        assert_eq!(setting(&quest, "btn_item"), [None].into());

        let seal = expand(&profile(&[], ""), "char_seal", 1, &root, &tables);
        assert_eq!(
            setting(&seal, "base_code/btn_cancel"),
            [Some("ixc.seal.code_cancellable is true")].into()
        );
        assert_eq!(setting(&seal, "base_pick/btn_cancel"), [None].into());
    }

    // NQP-048 (Q-2501): the guide's search modes, list of matches and page entry are optional: a layout without them
    // misses nothing required, and one with them binds each, the matches list by kind and the mode buttons inside
    // their group. They are list bindings of the window like any other (UIS-035A).
    #[test]
    fn nqp_048_q2501_guide_search_controls_are_optional_and_bind_when_present() {
        let profile = profile(&[], "");
        let result = expand(&profile, "helper", 1, &fixture(""), &BTreeMap::new());
        let missing: BTreeSet<_> = result.missing_required().collect();
        let optional: BTreeSet<_> = result.missing_optional().collect();
        for &path in foundation::GUIDE_SEARCH {
            assert!(!missing.contains(path), "{path} is required");
            assert!(optional.contains(&(path, "NQP-048")), "{path}: {optional:?}");
        }
        assert!(missing.contains("edit_level"), "{missing:?}");

        let root = fixture(&format!(
            "{}{}{}{}{}[[root.children.children]]\nid='btn_mode_place'\nkind='button'\nrect=[0,0,10,10]\n",
            fixture_control("list_matches", "list"),
            fixture_control("edit_page", "entry"),
            fixture_control("btn_modes_open", "button"),
            fixture_control("group_matches", "window"),
            fixture_control("group_modes", "window"),
        ));
        let result = expand(&profile, "helper", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "list_matches"), Some(&[0][..]));
        assert_eq!(resolved_path(&result, "edit_page"), Some(&[1][..]));
        assert_eq!(resolved_path(&result, "btn_modes_open"), Some(&[2][..]));
        assert_eq!(resolved_path(&result, "btn_mode_place"), Some(&[4, 0][..]));
        assert_eq!(resolved_path(&result, "btn_mode_name"), None);
        let optional: BTreeSet<_> = result.missing_optional().map(|(path, _)| path).collect();
        assert!(
            optional.contains("btn_mode_name") && !optional.contains("list_matches"),
            "{optional:?}"
        );
        // The wrong kind leaves the control unbound.
        let root = fixture(&fixture_control("list_matches", "text"));
        let result = expand(&profile, "helper", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "list_matches"), None);
        assert!(list_bindings()["helper"].contains("list_matches"));
    }

    // NQP-048 (Q-2525): the guide's `text_hint` is an optional text: a layout without it misses nothing required, one
    // with it binds it, and one of another kind leaves it unbound.
    #[test]
    fn nqp_048_q2525_the_guide_hint_is_an_optional_text() {
        let profile = profile(&[], "");
        let result = expand(&profile, "helper", 1, &fixture(""), &BTreeMap::new());
        assert!(!result.missing_required().any(|path| path == "text_hint"));
        assert!(
            result
                .missing_optional()
                .any(|missing| missing == ("text_hint", "NQP-048"))
        );
        let root = fixture(&fixture_control("text_hint", "text"));
        let result = expand(&profile, "helper", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "text_hint"), Some(&[0][..]));
        assert!(!result.missing_optional().any(|(path, _)| path == "text_hint"));
        let root = fixture(&fixture_control("text_hint", "button"));
        let result = expand(&profile, "helper", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "text_hint"), None);
    }

    #[test]
    fn helper_binds_the_fallback_body_only_for_lists_without_a_page_view() {
        for (views, has_faq, needs_fallback) in [
            ("[]", false, true),
            ("[{text='fixture_body'}]", false, false),
            ("[{text='fixture_body'}]", true, true),
            (
                "[{text='fixture_body'}, {from='faq', text='fixture_answer'}]",
                true,
                false,
            ),
        ] {
            let mut settings =
                format!("[nqp.helper]\ntabs=[{{tab='help',button='fixture_help_tab'}}]\npage_view={views}\n");
            if has_faq {
                settings.push_str("faq_view={group='fixture_faq',results='fixture_results',tree='fixture_tree',line='fixture_line'}\n");
            }
            let profile = profile(
                &[("profile/ui/quests_party.toml", &settings)],
                "'quests_party_ui'",
            );
            let result = expand(&profile, "helper", 1, &fixture(""), &BTreeMap::new());
            assert_eq!(
                result.missing_required().any(|path| path == "txt_help"),
                needs_fallback
            );
            assert!(result.missing_required().any(|path| path == "fixture_help_tab"));
            assert!(
                !result
                    .bindings
                    .iter()
                    .any(|entry| entry.path.starts_with("btn_tab_"))
            );
        }
    }

    // GST-012, NQP-001, HUD-007 rules 1 and 4: a journal role mapped only through `profile/ui/screens.toml` is bound
    // at that path from the window's root, so it is neither missing nor found by its canonical ID elsewhere; a mapped
    // path the layout lacks is missing and `required`; an empty path is unused; an `ids` entry decides first.
    #[test]
    fn gst_012_nqp_001_helper_roles_bind_their_screens_path_unless_ids_maps_them() {
        let profile = profile(
            &[
                (
                    "profile/ui/screens.toml",
                    "[helper]\ntree_help='fixture_group/fixture_rows'\ntxt_back='fixture_group/fixture_gone'\n\
                     txt_help=''\nedit_find='fixture_group/fixture_search'\n",
                ),
                (
                    "profile/ui/quests_party.toml",
                    "[nqp.windows.helper.ids]\nedit_find='fixture_find'\n",
                ),
            ],
            "'quests_party_ui'",
        );
        let group = "[[root.children]]\nid='fixture_group'\nkind='window'\nrect=[0,0,50,50]\n\
                     [[root.children.children]]\nid='fixture_rows'\nkind='tree'\nrect=[0,0,10,10]\n\
                     [[root.children.children]]\nid='fixture_search'\nkind='entry'\nrect=[0,0,10,10]\n\
                     font={role='ui',size=12}\n";
        let root = fixture(&format!(
            "{}{}{group}",
            fixture_control("fixture_find", "entry"),
            fixture_control("tree_help", "tree"),
        ));
        let result = expand(&profile, "helper", 1, &root, &BTreeMap::new());
        let binding = |path: &str| {
            let found: Vec<_> = result
                .bindings
                .iter()
                .filter(|entry| entry.path == path)
                .collect();
            assert!(found.len() <= 1, "{path}: {found:#?}");
            found.first().map(|entry| (entry.requirement, entry.node.clone()))
        };
        // The screens path wins over a canonical `tree_help` at the root (child 1).
        assert_eq!(
            binding("tree_help"),
            Some((Requirement::Required, Some(vec![2, 0])))
        );
        assert_eq!(binding("edit_find"), Some((Requirement::Required, Some(vec![0]))));
        assert_eq!(binding("txt_back"), Some((Requirement::Required, None)));
        assert_eq!(binding("txt_help"), None);
        let missing: BTreeSet<_> = result.missing_required().collect();
        assert!(
            !missing.contains("tree_help") && !missing.contains("edit_find"),
            "{missing:?}"
        );
        assert!(
            missing.contains("txt_back") && !missing.contains("txt_help"),
            "{missing:?}"
        );
        assert!(missing.contains("txt_talk"), "{missing:?}");

        // The run-time lookup is the same one.
        let tree = LayoutTree::new(&root);
        let resolve = |role| foundation::resolve_control_for_nation(&profile, &tree, "helper", role, 1);
        assert_eq!(resolve("tree_help"), tree.find(["fixture_group", "fixture_rows"]));
        assert_eq!(resolve("edit_find"), tree.find(["fixture_find"]));
        assert_eq!(resolve("txt_back"), None);
        assert_eq!(resolve("txt_help"), None);
    }

    // HLP-001 and HUD-008 (Q-1672): a journal control of another kind than its role is unresolved in the client's
    // binding list and run-time lookup alike, found by its canonical ID, through `profile/ui/screens.toml` or at a
    // profile path, and flagged as of the wrong kind rather than missing; a control of the right kind binds. The
    // viewer's expansion flags the same controls.
    #[test]
    fn hlp_001_hud_008_a_wrong_kind_helper_control_is_unresolved_and_flagged() {
        let profile = profile(
            &[
                (
                    "profile/ui/screens.toml",
                    "[helper]\ntxt_back='fixture_group/fixture_back'\n",
                ),
                (
                    "profile/ui/quests_party.toml",
                    "[nqp.helper]\ntabs=[{tab='help',button='fixture_tab'}]\n",
                ),
            ],
            "'quests_party_ui'",
        );
        let root = fixture(&format!(
            "{}{}{}{}[[root.children.children]]\nid='fixture_back'\nkind='button'\nrect=[0,0,10,10]\n",
            fixture_control("txt_talk", "button"),
            fixture_control("tree_list", "tree"),
            fixture_control("fixture_tab", "text"),
            fixture_control("fixture_group", "window"),
        ));
        let tree = LayoutTree::new(&root);
        let client = foundation::expand(&tree, &profile, "helper", 1, None);
        let viewer = expand(&profile, "helper", 1, &root, &BTreeMap::new());
        let flags = |bindings: Vec<(String, bool, bool)>, path: &str| {
            let found: Vec<_> = bindings
                .into_iter()
                .filter(|(entry, ..)| entry == path)
                .map(|(_, bound, wrong_kind)| (bound, wrong_kind))
                .collect();
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            found[0]
        };
        for (path, expected) in [
            ("txt_talk", (false, true)),
            ("txt_back", (false, true)),
            ("fixture_tab", (false, true)),
            ("tree_list", (true, false)),
            ("txt_default", (false, false)),
        ] {
            let client_flags = client
                .bindings
                .iter()
                .map(|entry| (entry.path.clone(), entry.node.is_some(), entry.wrong_kind))
                .collect();
            let viewer_flags = viewer
                .bindings
                .iter()
                .map(|entry| (entry.path.clone(), entry.node.is_some(), entry.wrong_kind))
                .collect();
            assert_eq!(flags(client_flags, path), expected, "client {path}");
            assert_eq!(flags(viewer_flags, path), expected, "viewer {path}");
        }
        let unresolved: BTreeMap<_, _> = client.unresolved_required().collect();
        assert_eq!(unresolved.get("txt_talk"), Some(&true));
        assert_eq!(unresolved.get("txt_back"), Some(&true));
        assert_eq!(unresolved.get("txt_default"), Some(&false));
        assert_eq!(unresolved.get("tree_list"), None);

        let resolve = |role| foundation::resolve_control_for_nation(&profile, &tree, "helper", role, 1);
        assert_eq!(resolve("txt_talk"), None);
        assert_eq!(resolve("txt_back"), None);
        assert_eq!(resolve("tree_list"), tree.find(["tree_list"]));
    }

    // HUD-002 and HUD-008 (Q-1672): a HUD window control the search path has only with another kind than its
    // binding, by its canonical ID or by a per-nation `ids` value, is unresolved and flagged as of the wrong kind;
    // a control of the right kind later on the path still binds, and an absent one is not flagged. The client's
    // expansion and the viewer's agree.
    #[test]
    fn hud_008_a_wrong_kind_hud_control_is_flagged_unless_the_path_has_the_right_kind() {
        let profile = profile(
            &[(
                "profile/hud.toml",
                "[windows.hp_bar.ids]\ntext_id={1='fixture_name'}\n",
            )],
            "'hud'",
        );
        let root = fixture(&format!(
            "{}{}{}{}[[root.children.children]]\nid='Text_HP'\nkind='text'\nrect=[0,0,10,10]\n\
             font={{role='ui',size=12}}\n",
            fixture_control("Progress_HP", "text"),
            fixture_control("Text_HP", "button"),
            fixture_control("fixture_name", "button"),
            fixture_control("group_minimap", "window"),
        ));
        let tree = LayoutTree::new(&root);
        let client = hud::expand_for_nation(&tree, &profile, crate::engine::hud::WindowRole::HpBar, 1);
        let viewer = expand(&profile, "hp_bar", 1, &root, &BTreeMap::new());
        let flags = |bindings: Vec<(String, bool, bool)>, path: &str| {
            let found: Vec<_> = bindings
                .into_iter()
                .filter(|(entry, ..)| entry == path)
                .map(|(_, bound, wrong_kind)| (bound, wrong_kind))
                .collect();
            assert_eq!(found.len(), 1, "{path}: {found:?}");
            found[0]
        };
        for (path, expected) in [
            ("Progress_HP", (false, true)),
            ("text_id", (false, true)),
            ("Text_HP", (true, false)),
            ("Text_MSP", (false, false)),
        ] {
            let client_flags = client
                .bindings
                .iter()
                .map(|entry| (entry.path.clone(), entry.node.is_some(), entry.wrong_kind))
                .collect();
            let viewer_flags = viewer
                .bindings
                .iter()
                .map(|entry| (entry.path.clone(), entry.node.is_some(), entry.wrong_kind))
                .collect();
            assert_eq!(flags(client_flags, path), expected, "client {path}");
            assert_eq!(flags(viewer_flags, path), expected, "viewer {path}");
        }
        assert_eq!(
            client.controls().get("Text_HP"),
            tree.find(["group_minimap", "Text_HP"]).as_ref()
        );
        assert_eq!(resolved_path(&viewer, "Text_HP"), Some(&[3, 0][..]));
        let unresolved: BTreeMap<_, _> = client.unresolved_required().collect();
        assert_eq!(unresolved.get("Progress_HP"), Some(&true));
        assert_eq!(unresolved.get("text_id"), Some(&true));
        assert_eq!(unresolved.get("Text_MSP"), Some(&false));
        assert_eq!(unresolved.get("Text_HP"), None);
    }

    // HUD-007 and HUD-032 (Q-1961): the status bar's experience roles are optional, required once the profile maps
    // them, and bound to the mapped controls; the task bar's stay required.
    #[test]
    fn hud_032_status_bar_experience_roles_are_optional_unless_mapped() {
        use crate::engine::hud::WindowRole::{HpBar, TaskBar};
        let plain = profile(&[("profile/hud.toml", "")], "'hud'");
        let mapped = profile(
            &[(
                "profile/hud.toml",
                "[windows.hp_bar.ids]\nprogress_exp='bar_level'\nprogress_exp_tenth='bar_step'\n\
                 str_exp='label_level'\n",
            )],
            "'hud'",
        );
        let root = fixture(&format!(
            "{}{}{}",
            fixture_control("bar_level", "progress"),
            fixture_control("bar_step", "progress"),
            fixture_control("label_level", "text"),
        ));
        let tree = LayoutTree::new(&root);
        let mark = |profile: &Profile, role, path: &str| {
            let expanded = hud::expand_for_nation(&tree, profile, role, 1);
            let entry = expanded.bindings.iter().find(|entry| entry.path == path);
            entry.map(|entry| (entry.requirement, entry.node.is_some()))
        };
        let optional = Requirement::Optional { rule: "HUD-032" };
        for (path, control) in [
            ("progress_exp", "bar_level"),
            ("progress_exp_tenth", "bar_step"),
            ("str_exp", "label_level"),
        ] {
            assert_eq!(mark(&plain, HpBar, path), Some((optional, false)), "{path}");
            assert_eq!(
                mark(&mapped, HpBar, path),
                Some((Requirement::Required, true)),
                "{path}"
            );
            let controls = hud::expand_for_nation(&tree, &mapped, HpBar, 1).controls();
            assert_eq!(controls.get(path), tree.find([control]).as_ref(), "{path}");
        }
        assert_eq!(
            mark(&plain, TaskBar, "progress_exp"),
            Some((Requirement::Required, false))
        );
        assert_eq!(
            mark(&plain, TaskBar, "str_exp"),
            Some((Requirement::Required, false))
        );
        assert_eq!(mark(&plain, TaskBar, "progress_exp_tenth"), None);
        let expanded = hud::expand_for_nation(&tree, &plain, HpBar, 1);
        let roles = ["progress_exp", "progress_exp_tenth", "str_exp"];
        assert!(
            expanded
                .unresolved_required()
                .all(|(path, _)| !roles.contains(&path))
        );
    }

    #[test]
    fn world_map_note_kinds_resolve_inside_their_popup_or_at_an_explicit_path() {
        let profile = profile(
            &[
                (
                    "profile/ui/helper.toml",
                    r#"
[hlp.world_map]
note_kinds=[
    {kind=0,image='tex/fixture.ktx2',size=16,button='btn_kind_0'},
    {kind=1,image='tex/fixture.ktx2',size=16,button='fixture_popup/fixture_choice'},
    {kind=2,image='tex/fixture.ktx2',size=16,button='btn_kind_2'},
    {kind=3,image='tex/fixture.ktx2',size=16,button='btn_kind_3'},
]
"#,
                ),
                (
                    "profile/hud.toml",
                    r#"
[windows.world_map.ids]
grp_kind='fixture_popup'
btn_kind_0='fixture_pin'
btn_kind_3=''
"#,
                ),
            ],
            "'helper_ui','hud'",
        );
        let root = fixture(
            r#"
[[root.children]]
id='btn_kind_2'
kind='button'
rect=[0,0,10,10]
[[root.children]]
id='fixture_popup'
kind='window'
rect=[0,0,50,50]
[[root.children.children]]
id='fixture_pin'
kind='button'
rect=[0,0,10,10]
[[root.children.children]]
id='fixture_choice'
kind='button'
rect=[0,0,10,10]
[[root.children.children]]
id='btn_kind_2'
kind='window'
rect=[0,0,10,10]
"#,
        );
        let result = expand(&profile, "world_map", 1, &root, &BTreeMap::new());
        assert_eq!(
            resolved_path(&result, "grp_kind/btn_kind_0"),
            Some([1, 0].as_slice())
        );
        assert_eq!(
            resolved_path(&result, "fixture_popup/fixture_choice"),
            Some([1, 1].as_slice())
        );
        assert!(
            result
                .missing_required()
                .any(|path| path == "grp_kind/btn_kind_2")
        );
        assert!(
            !result
                .bindings
                .iter()
                .any(|entry| entry.path.ends_with("btn_kind_3"))
        );
    }

    /// HLP-071 (Q-2411): `hlp.world_map.note_kinds` holds at most 32 rows.
    #[test]
    fn hlp_071_note_kinds_accept_32_rows_and_refuse_33() {
        use crate::engine::{engine_tables, profile_schema};
        let load = |rows: u32| {
            let kinds = (0..rows)
                .map(|kind| {
                    format!(
                        "{{kind={kind},image='tex/fixture.ktx2',size=16,button='grp_note_edit/btn_{kind}'}}"
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let source = MemorySource::new()
                .with(
                    crate::MANIFEST_ID,
                    "name='ui-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['helper_ui','hud']",
                )
                .with(
                    "profile/ui/helper.toml",
                    format!("[hlp.world_map]\nnote_kinds=[{kinds}]\n"),
                )
                .with("profile/hud.toml", "");
            Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
        };
        match load(32) {
            Ok(profile) => assert_eq!(profile.list("hlp.world_map.note_kinds").map(<[_]>::len), Some(32)),
            Err(error) => panic!("32 kinds refused: {error}"),
        }
        assert!(load(33).is_err(), "33 kinds accepted");
    }

    /// HLP-073A (Q-2411): `btn_kind` and `grp_kind` may be missing without a fault only when the profile lists kinds
    /// and every kind's button lies inside `grp_note_edit`; with one kind left in the popup, or with no kinds, both
    /// are required as before.
    #[test]
    fn hlp_073a_kind_popup_and_toggle_may_be_missing_only_with_every_kind_button_in_the_editor() {
        let root = fixture(
            r#"
[[root.children]]
id='grp_note_edit'
kind='window'
rect=[0,0,50,50]
[[root.children.children]]
id='btn_memo'
kind='button'
rect=[0,0,10,10]
[[root.children.children]]
id='btn_flag'
kind='button'
rect=[10,0,20,10]
"#,
        );
        let report = |kinds: &str| {
            let file = format!("[hlp.world_map]\nnote_kinds=[{kinds}]\n");
            let profile = profile(
                &[
                    ("profile/ui/helper.toml", file.as_str()),
                    ("profile/hud.toml", ""),
                ],
                "'helper_ui','hud'",
            );
            let result = expand(&profile, "world_map", 1, &root, &BTreeMap::new());
            let missing: Vec<_> = result
                .missing_required()
                .filter(|path| matches!(*path, "grp_note_edit/btn_kind" | "grp_kind"))
                .map(str::to_owned)
                .collect();
            (
                missing,
                resolved_path(&result, "grp_note_edit/btn_flag").is_some(),
            )
        };
        let memo = "{kind=0,image='tex/fixture.ktx2',size=16,button='grp_note_edit/btn_memo'}";
        let flag = "{kind=5,image='tex/fixture.ktx2',size=16,button='grp_note_edit/btn_flag'}";
        let popup = "{kind=1,image='tex/fixture.ktx2',size=16,button='btn_kind_1'}";
        let both = ["grp_note_edit/btn_kind", "grp_kind"];
        assert_eq!(report(&format!("{memo},{flag}")), (vec![], true));
        assert_eq!(report(&format!("{memo},{flag},{popup}")).0, both);
        assert_eq!(report("").0, both);
    }

    #[test]
    fn quest_viewer_tag_and_shade_accept_group_paths() {
        let profile = profile(
            &[(
                "profile/ui/quests_party.toml",
                r#"
[nqp.windows.quest_viewer.ids]
img_tag_1='fixture_overlays/tag'
img_shade_1='fixture_overlays/shade'
img_npc='fixture_overlays/tag'
"#,
            )],
            "'quests_party_ui'",
        );
        let root = written_fixture(
            r#"
[[root.children]]
id='fixture_overlays'
kind='window'
rect=[0,0,30,30]
[[root.children.children]]
id='tag'
kind='window'
rect=[0,0,30,30]
[[root.children.children.children]]
kind='image'
rect=[0,0,30,30]
[[root.children.children]]
id='shade'
kind='window'
rect=[0,0,30,30]
[[root.children.children.children]]
kind='image'
rect=[0,0,30,30]
[[root.children]]
id='img_tag_2'
kind='image'
rect=[0,0,30,30]
[[root.children]]
id='img_shade_2'
kind='image'
rect=[0,0,30,30]
"#,
        );
        let result = expand(&profile, "quest_viewer", 1, &root, &BTreeMap::new());
        for (role, path) in [
            ("img_tag_1", [0, 0].as_slice()),
            ("img_shade_1", [0, 1].as_slice()),
            ("img_tag_2", [1].as_slice()),
            ("img_shade_2", [2].as_slice()),
        ] {
            assert_eq!(resolved_path(&result, role), Some(path), "{role}");
        }
        assert!(result.missing_required().any(|path| path == "img_npc"));
    }

    #[test]
    fn world_map_link_highlight_accepts_any_element_kind() {
        // HLP-063 (Q-1547): a highlight is any element path, an image or a group, shown and hidden as a whole.
        let profile = profile(
            &[(
                "profile/ui/helper.toml",
                r#"
[hlp.world_map]
links=[
    {area='fixture_area',highlight='fixture_group'},
    {area='fixture_area',highlight='fixture_image'},
    {area='fixture_area',highlight='fixture_absent'},
]
"#,
            )],
            "'helper_ui'",
        );
        let root = fixture(
            r#"
[[root.children]]
id='fixture_area'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
[[root.children]]
id='fixture_group'
kind='window'
rect=[0,0,30,30]
[[root.children.children]]
id=''
kind='image'
rect=[0,0,30,30]
[[root.children]]
id='fixture_image'
kind='image'
rect=[0,0,30,30]
"#,
        );
        let result = expand(&profile, "world_map", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "fixture_group"), Some([1].as_slice()));
        assert_eq!(resolved_path(&result, "fixture_image"), Some([2].as_slice()));
        assert!(result.missing_required().any(|path| path == "fixture_absent"));
        assert!(
            !result
                .missing_required()
                .any(|path| path == "fixture_group" || path == "fixture_image")
        );
    }

    #[test]
    fn world_map_page_groups_and_areas_require_the_declared_kind_and_full_path() {
        let profile = profile(&[], "");
        let root = fixture(
            r#"
[[root.children]]
id='fixture_page'
kind='window'
rect=[0,0,50,50]
[[root.children.children]]
id='fixture_panel'
kind='window'
rect=[0,0,40,40]
[[root.children.children.children]]
id='fixture_area'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
"#,
        );
        let tables = BTreeMap::from([(
            "world_map_pages".into(),
            table(
                "world_map_pages",
                r#"
[[row]]
id=1
kind='world'
title='fixture.overview'
group='fixture_page'
list_order=0
npc_marks=false
[[row]]
id=2
kind='zone'
title='fixture.zone'
group='fixture_page/fixture_panel'
area='fixture_page/fixture_area'
world=[0.0,0.0,1.0,1.0]
list_order=1
npc_marks=false
[[row]]
id=3
kind='close_up'
title='fixture.close_up'
group='fixture_page/fixture_panel/fixture_area'
area='fixture_page/fixture_panel/fixture_area'
world=[0.0,0.0,1.0,1.0]
list_order=2
npc_marks=false
"#,
            ),
        )]);
        let result = expand(&profile, "world_map", 1, &root, &tables);
        assert_eq!(resolved_path(&result, "fixture_page"), Some([0].as_slice()));
        assert_eq!(
            resolved_path(&result, "fixture_page/fixture_panel"),
            Some([0, 0].as_slice())
        );
        assert_eq!(
            resolved_path(&result, "fixture_page/fixture_panel/fixture_area"),
            Some([0, 0, 0].as_slice())
        );
        assert!(
            result
                .missing_required()
                .any(|path| path == "fixture_page/fixture_area")
        );
        assert!(
            result
                .bindings
                .iter()
                .any(|entry| entry.path == "fixture_page/fixture_panel/fixture_area"
                    && entry.kind == Kind::Window
                    && entry.node.is_none())
        );
    }

    #[test]
    fn castle_fee_is_required_only_when_an_action_is_configured() {
        let root = fixture("");
        let tables = BTreeMap::new();
        let disabled = profile(&[], "");
        let result = expand(&disabled, "castle_tariff", 1, &root, &tables);
        assert!(!result.bindings.iter().any(|entry| entry.path == "btn_fee"));
        let enabled = profile(
            &[("profile/wkc.toml", "[wkc.siege]\nfee_button='request:set_fee'")],
            "'wkc'",
        );
        let result = expand(&enabled, "castle_tariff", 1, &root, &tables);
        assert!(result.missing_required().any(|path| path == "btn_fee"));
    }

    /// WKC-081A (Q-2519): with `wkc.report.votes = "text"`, `report_check` needs `text_yesno` and no row vote
    /// texts; `rows` and `selected` keep theirs and do not bind `text_yesno`.
    #[test]
    fn wkc_081a_q2519_text_votes_need_text_yesno() {
        let tables = BTreeMap::new();
        let votes = |mode: &str| {
            profile(
                &[("profile/wkc.toml", &format!("[wkc.report]\nvotes = '{mode}'"))],
                "'wkc'",
            )
        };
        let bound = |result: &Expanded<Vec<usize>>, path: &str| {
            result.bindings.iter().any(|entry| entry.path == path)
        };
        let empty = fixture("");
        let text = expand(&votes("text"), "report_check", 1, &empty, &tables);
        assert!(text.missing_required().any(|path| path == "text_yesno"));
        let with_yesno = fixture(
            &["text_yesno", "text_user0", "text_user1"]
                .map(|id| fixture_control(id, "text"))
                .concat(),
        );
        let text = expand(&votes("text"), "report_check", 1, &with_yesno, &tables);
        assert_eq!(resolved_path(&text, "text_yesno"), Some(&[0][..]));
        assert_eq!(resolved_path(&text, "text_user1"), Some(&[2][..]));
        assert!(!text.missing_required().any(|path| path == "text_yesno"));
        for path in ["text_agree0", "text_opposite0", "text_agree1", "text_opposite1"] {
            assert!(!bound(&text, path), "{path}");
        }
        let selected = expand(&votes("selected"), "report_check", 1, &with_yesno, &tables);
        assert!(!bound(&selected, "text_yesno"));
        assert!(selected.missing_required().any(|path| path == "text_agree0"));
        assert!(!bound(&selected, "text_agree1"));
        let rows = expand(&votes("rows"), "report_check", 1, &with_yesno, &tables);
        assert!(!bound(&rows, "text_yesno"));
        assert!(rows.missing_required().any(|path| path == "text_agree0"));
        assert!(bound(&rows, "text_opposite1"));
    }

    #[test]
    fn story_skip_hint_is_optional() {
        let profile = profile(&[], "");
        let result = foundation::expand(&LayoutTree::new(&fixture("")), &profile, "story_bottom", 1, None);
        assert!(
            result
                .missing_optional()
                .any(|entry| entry == ("txt_skip", "BLC-042"))
        );
        assert!(result.missing_required().any(|path| path == "img_background"));
    }

    #[test]
    fn quest_reward_uses_an_unqualified_key_with_an_absolute_value() {
        let profile = profile(
            &[(
                "profile/ui/quests_party.toml",
                "[nqp.windows.quest_reward.ids]\narea_0='group_0/fixture_cell'",
            )],
            "'quests_party_ui'",
        );
        let root = fixture(
            r#"
[[root.children]]
id='group_0'
kind='window'
rect=[0,0,40,40]
[[root.children.children]]
id='fixture_cell'
kind='area'
area_kind='fixture'
rect=[0,0,20,20]
"#,
        );
        let result = expand(&profile, "quest_reward", 1, &root, &BTreeMap::new());
        assert!(result.bindings.iter().any(|entry| entry.path == "group_0/area_0"
            && entry.requirement == Requirement::Required
            && entry.node.as_deref() == Some(&[0, 0])));
    }

    // HUD-008 (Q-1276): a path binding `P/C` resolves by the whole path's `ids` value (rule 1), else the
    // last step's value containing `/` (rule 2), else `P` as a single ID and each later step among the
    // direct children by its `ids` value without `/` or its canonical ID (rule 3).
    #[test]
    fn hud_008_path_bindings_resolve_by_whole_path_last_step_then_panel_steps() {
        let profile = profile(
            &[(
                "profile/ui/quests_party.toml",
                r#"
[nqp.windows.quest_reward.ids]
group_0='fixture_box'
area_0='cell'
'group_1/area_1'='spare/slot'
area_2='spare/other'
"#,
            )],
            "'quests_party_ui'",
        );
        let area = |id: &str| {
            format!(
                "[[root.children.children]]\nid='{id}'\nkind='area'\narea_kind='fixture'\nrect=[0,0,20,20]\n"
            )
        };
        let group = |id: &str| format!("[[root.children]]\nid='{id}'\nkind='window'\nrect=[0,0,40,40]\n");
        let mut children = String::new();
        for (panel, cells) in [
            ("fixture_box", ["area_0", "cell"].as_slice()),
            ("group_1", ["area_1"].as_slice()),
            ("spare", ["slot", "other"].as_slice()),
            ("group_2", ["area_2"].as_slice()),
            ("group_3", ["area_3"].as_slice()),
        ] {
            children.push_str(&group(panel));
            for cell in cells {
                children.push_str(&area(cell));
            }
        }
        let result = expand(&profile, "quest_reward", 1, &fixture(&children), &BTreeMap::new());
        for (path, node) in [
            // Rule 3: the panel by its `ids` value, then the step by its value among its children.
            ("group_0/area_0", [0, 1]),
            // Rule 1: the whole path's value, from the window root, over the canonical path.
            ("group_1/area_1", [2, 0]),
            // Rule 2: the last step's value contains `/`: from the window root.
            ("group_2/area_2", [2, 1]),
            // No mapping: canonical IDs.
            ("group_3/area_3", [4, 0]),
        ] {
            assert_eq!(resolved_path(&result, path), Some(&node[..]), "{path}");
        }
    }

    // FAM-001 (T-FAM-01): familiar windows resolve their controls among the descendants (case ignored) of
    // `fam.windows.<window>.search`, through `.ids`; a numbered run ends at the first missing number, nation
    // images are each looked up alone, and missing controls are listed (LAY-060).
    #[test]
    fn fam_001_familiar_windows_resolve_controls_through_id_maps_and_list_missing_ones() {
        let nested = |id: &str, kind: &str| {
            fixture_control(id, kind).replace("[[root.children]]", "[[root.children.children]]")
        };
        let mut children = String::from("[[root.children]]\nid='panel'\nkind='window'\nrect=[0,0,90,90]\n");
        for (id, kind) in [
            ("fixture_level", "text"),
            ("TXT_PROGRESS", "text"),
            ("txt_attack", "text"),
            ("txt_defence", "text"),
            ("txt_resist_0", "text"),
            ("txt_resist_1", "text"),
            ("txt_resist_3", "text"),
            ("txt_name", "text"),
            ("txt_hp", "text"),
            ("txt_mp", "text"),
            ("txt_satiety", "text"),
            ("bar_hp", "progress"),
            ("bar_mp", "progress"),
            ("bar_satiety", "progress"),
            // The wrong kind does not bind.
            ("bar_progress", "text"),
        ] {
            children.push_str(&nested(id, kind));
        }
        // Outside the search group: not found.
        children.push_str(&fixture_control("img_familiar", "image"));
        let root = fixture(&children);
        let profile = profile(
            &[(
                crate::engine::familiar_profile::FILE,
                "[fam.windows.familiar_state]\nsearch = ['panel']\n[fam.windows.familiar_state.ids]\ntxt_level = 'fixture_level'",
            )],
            "'companions_ui'",
        );
        let result = expand(&profile, "familiar_state", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "txt_level"), Some(&[0, 0][..]));
        assert_eq!(resolved_path(&result, "txt_progress"), Some(&[0, 1][..]));
        assert_eq!(resolved_path(&result, "txt_resist_1"), Some(&[0, 5][..]));
        assert!(
            !result.bindings.iter().any(|entry| entry.path == "txt_resist_3"),
            "the run ends at the first missing number"
        );
        assert_eq!(
            result.missing_required().collect::<Vec<_>>(),
            ["bar_progress", "img_familiar"]
        );

        // Without the search path the whole window is searched; nation images are sparse.
        let mut children = String::new();
        for (id, kind) in [
            ("img_nation_0", "image"),
            ("img_nation_2", "image"),
            ("txt_name", "text"),
            ("txt_level", "text"),
            ("txt_hp", "text"),
            ("txt_mp", "text"),
            ("txt_progress", "text"),
            ("txt_message", "text"),
            ("list_commands", "list"),
        ] {
            children.push_str(&fixture_control(id, kind));
        }
        let root = fixture(&children);
        let result = expand(&profile, "companion_commands", 1, &root, &BTreeMap::new());
        assert_eq!(resolved_path(&result, "img_nation_0"), Some(&[0][..]));
        assert_eq!(resolved_path(&result, "img_nation_2"), Some(&[1][..]));
        assert_eq!(resolved_path(&result, "list_commands"), Some(&[8][..]));
        assert!(
            result
                .missing_optional()
                .any(|entry| entry == ("img_nation_1", "FAM-070"))
        );
        assert_eq!(result.missing_required().collect::<Vec<_>>(), ["btn_close"]);
    }

    // FAM-033 (Q-2244): the items page binds an optional `img_familiar` image; without it nothing is missing.
    #[test]
    fn q2244_familiar_items_binds_an_optional_img_familiar() {
        let profile = profile(&[], "");
        let mut children = String::new();
        for (id, kind) in [
            ("area_feed", "area"),
            ("group_feed_confirm", "window"),
            ("img_familiar", "image"),
        ] {
            children.push_str(&fixture_control(id, kind));
        }
        let result = expand(
            &profile,
            "familiar_items",
            1,
            &fixture(&children),
            &BTreeMap::new(),
        );
        assert_eq!(resolved_path(&result, "img_familiar"), Some(&[2][..]));
        let binding = result
            .bindings
            .iter()
            .find(|entry| entry.path == "img_familiar")
            .unwrap();
        assert_eq!(binding.requirement, Requirement::Optional { rule: "FAM-033" });

        let without = expand(
            &profile,
            "familiar_items",
            1,
            &fixture(&children.replace("img_familiar", "img_other")),
            &BTreeMap::new(),
        );
        assert!(!without.missing_required().any(|path| path == "img_familiar"));
        assert!(
            without
                .missing_optional()
                .any(|entry| entry == ("img_familiar", "FAM-033"))
        );
    }

    #[test]
    fn stance_and_board_work_bindings_follow_profile_data() {
        let profile = profile(&[], "");
        let root = fixture(
            r#"
[[root.children]]
id='group_layout_0'
kind='window'
rect=[0,0,40,40]
"#,
        );
        let tables = BTreeMap::from([
            (
                "companion_kinds".into(),
                table(
                    "companion_kinds",
                    r#"
[[row]]
id=1
key='test_helper'
role='familiar'
template=1
stances=['protect']
[[row]]
id=2
key='test_guard'
role='guard'
template=2
stances=['hold']
"#,
                ),
            ),
            (
                "board_sections".into(),
                table(
                    "board_sections",
                    r#"
[[row]]
section=1
group='group_one'
prefix='row_'
rows=2
[[row]]
section=2
group='group_two'
prefix='row_'
rows=2
value_text='fixture.work'
"#,
                ),
            ),
        ]);
        let result = expand(&profile, "familiar_bar", 1, &root, &tables);
        let stances: Vec<_> = result
            .missing_required()
            .filter(|path| path.contains("stance"))
            .collect();
        assert_eq!(stances, ["group_layout_0/btn_stance_protect"]);
        let result = expand(&profile, "vote_board", 1, &root, &tables);
        let missing: Vec<_> = result.missing_required().collect();
        assert!(missing.contains(&"group_one/row_id_1"));
        assert!(missing.contains(&"group_two/row_work_1"));
        assert!(
            !result
                .bindings
                .iter()
                .any(|entry| entry.path.starts_with("group_one/row_work"))
        );
        assert!(!missing.contains(&"nation_image_1"));
    }

    /// WKC-001 (Q-2427): the vote board's nation pictures may be texts standing for them: the own nation's text is
    /// bound and the other's is kept to be hidden. Another window's nation pictures stay images.
    #[test]
    fn wkc_001_q2427_vote_board_nation_pictures_may_be_texts() {
        let ids = "nation_image_1 = 'str_first'\nnation_image_2 = 'str_second'\n";
        let profile = profile(
            &[(
                "profile/wkc.toml",
                &format!("[wkc.windows.vote_board.ids]\n{ids}[wkc.windows.election.ids]\n{ids}"),
            )],
            "'wkc'",
        );
        let mut children = String::new();
        for id in ["str_first", "str_second"] {
            children.push_str(&fixture_control(id, "text"));
        }
        let root = fixture(&children);
        let tables = BTreeMap::new();
        let board = expand(&profile, "vote_board", 1, &root, &tables);
        assert_eq!(resolved_path(&board, "nation_image_1"), Some(&[0][..]));
        assert_eq!(resolved_path(&board, "nation_image_2"), Some(&[1][..]));
        let other = board
            .bindings
            .iter()
            .find(|entry| entry.path == "nation_image_2")
            .map(|entry| entry.requirement);
        assert_eq!(other, Some(Requirement::HideOnly));
        let tree = LayoutTree::new(&root);
        let lookup = world::Lookup::for_nation(&tree, &profile, "vote_board", 1).unwrap();
        assert_eq!(
            world::nation_images(&lookup)
                .map(|(nation, _)| nation)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        let election = expand(&profile, "election", 1, &root, &tables);
        assert_eq!(resolved_path(&election, "nation_image_1"), None);
        let lookup = world::Lookup::for_nation(&tree, &profile, "election", 1).unwrap();
        assert_eq!(world::nation_images(&lookup).count(), 0);
    }

    /// WKC-110 (Q-2499): the grid cloak shop binds `btn_pattern_prev`, `btn_pattern_next` and `text_pattern_page` as
    /// optional controls; a layout without them misses none of them. The row mode looks none of them up.
    #[test]
    fn wkc_110_q2499_the_grid_cloak_shop_binds_its_pattern_pages_as_optional() {
        const PAGES: [&str; 3] = ["btn_pattern_prev", "btn_pattern_next", "text_pattern_page"];
        let grid = profile(&[("profile/wkc.toml", "[wkc.cloak]\nmode='grid'")], "'wkc'");
        let tables = BTreeMap::new();
        let children: String = [
            ("btn_pattern_prev", "button"),
            ("btn_pattern_next", "button"),
            ("text_pattern_page", "text"),
        ]
        .into_iter()
        .map(|(id, kind)| fixture_control(id, kind))
        .collect();
        let paged = expand(&grid, "cloak_shop", 1, &fixture(&children), &tables);
        for (index, path) in PAGES.into_iter().enumerate() {
            assert_eq!(resolved_path(&paged, path), Some(&[index][..]), "{path}");
            let requirement = paged
                .bindings
                .iter()
                .find(|entry| entry.path == path)
                .map(|entry| entry.requirement);
            assert_eq!(
                requirement,
                Some(Requirement::Optional { rule: "WKC-110" }),
                "{path}"
            );
        }
        let bare = expand(&grid, "cloak_shop", 1, &fixture(""), &tables);
        let missing: Vec<_> = bare.missing_required().collect();
        assert!(missing.contains(&"btn_base_prev"), "{missing:?}");
        for path in PAGES {
            assert!(!missing.contains(&path), "{path}");
        }
        let rows = profile(&[("profile/wkc.toml", "[wkc.cloak]\nmode='rows'")], "'wkc'");
        let rows = expand(&rows, "cloak_shop", 1, &fixture(&children), &tables);
        for path in PAGES {
            assert!(!rows.bindings.iter().any(|entry| entry.path == path), "{path}");
        }
    }

    #[test]
    fn optional_bindings_cite_their_spec_rule() {
        let profile = profile(&[], "");
        let root = fixture("");
        let tables = BTreeMap::new();
        let index = WindowTable::new(&profile, &tables);
        let mut count = 0;
        for name in index.names() {
            for binding in index.expand(name, 1, &root).bindings {
                if let Requirement::Optional { rule } = binding.requirement {
                    assert!(!rule.is_empty(), "{name}/{}", binding.path);
                    count += 1;
                }
            }
        }
        assert!(count > 0);
    }

    #[test]
    fn vitals_bars_skip_effect_only_layers() {
        let effects = table("effects", "[[row]]\nid=12");
        let profile = profile_with_source(
            MemorySource::new().with("tables/effects.cstbl", effects.as_bytes()),
            &[(
                "profile/hud.toml",
                "[vitals]\nlayers=[{control='',layer=7,effect=12},{control='fixture_layer',layer=8}]",
            )],
            "'hud'",
        );
        let root = written_fixture(&fixture_control("fixture_layer", "progress"));
        for name in ["hp_bar", "target_bar"] {
            let result = expand(&profile, name, 1, &root, &BTreeMap::new());
            assert!(
                !result.bindings.iter().any(|entry| entry.path.is_empty()),
                "{name}"
            );
            assert!(result.bindings.iter().any(|entry| entry.path == "fixture_layer"
                && entry.kind == Kind::Progress
                && entry.requirement == Requirement::Required
                && entry.node.as_deref() == Some(&[0])));
        }
    }

    #[test]
    fn loot_allows_layouts_without_close_take_all_or_money_text() {
        let profile = profile(&[], "");
        let root = written_fixture(&fixture_control("fixture_background", "image"));
        let result = expand(&profile, "loot", 1, &root, &BTreeMap::new());
        assert_eq!(result.missing_required().count(), 0);
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [
                ("btn_close", "MAP-417"),
                ("btn_take_all", "MAP-417"),
                ("text_money", "IWN-095"),
            ]
        );

        let mapped = self::profile(
            &[
                (
                    "profile/ui/items.toml",
                    "[iwn.windows.loot.ids]\nbtn_close=''\nbtn_take_all='fixture_collect'",
                ),
                (
                    "strings/en/items.toml",
                    "[items]\ncannot_equip='Cannot equip'\ndestroy_confirm='Destroy?'\n[items.count]\nquantity='Quantity'",
                ),
            ],
            "",
        );
        let result = expand(&mapped, "loot", 1, &root, &BTreeMap::new());
        assert_eq!(result.missing_required().collect::<Vec<_>>(), ["btn_take_all"]);
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [("text_money", "IWN-095")]
        );
    }

    #[test]
    fn npc_menus_bind_fallback_captions_and_close_buttons_when_present() {
        let profile = profile(&[], "");
        let tables = BTreeMap::from([(
            "npc_menus".into(),
            table(
                "npc_menus",
                r#"
[[row]]
id=1
window='fixture_menu'
choices=[{control='fixture_exit',label_control='fixture_label',action='close'}]
[[row]]
id=2
window='fixture_titled_menu'
choices=[{control='btn_close',action='close'}]
[[row]]
id=3
window='fixture_titled_menu'
title='fixture.greeting'
[[row]]
id=4
window='fixture_escape_menu'
choices=[{control='fixture_open',action='shop'}]
"#,
            ),
        )]);
        let windows = WindowTable::new(&profile, &tables);
        let choices = fixture_control("fixture_exit", "button") + &fixture_control("fixture_label", "text");
        let root = written_fixture(&choices);
        let result = windows.expand("fixture_menu", 1, &root);
        assert_eq!(result.missing_required().count(), 0);
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [("Text_Title", "IWN-061"), ("btn_close", "IWN-061")]
        );

        let root = written_fixture(
            &(choices + &fixture_control("Text_Title", "text") + &fixture_control("btn_close", "button")),
        );
        let result = windows.expand("fixture_menu", 1, &root);
        assert_eq!(resolved_path(&result, "Text_Title"), Some([2].as_slice()));
        assert_eq!(resolved_path(&result, "btn_close"), Some([3].as_slice()));

        let result = windows.expand("fixture_titled_menu", 1, &written_fixture(""));
        assert_eq!(
            result.missing_required().collect::<Vec<_>>(),
            ["Text_Title", "btn_close"]
        );

        let root = written_fixture(&fixture_control("fixture_open", "button"));
        let result = windows.expand("fixture_escape_menu", 1, &root);
        assert_eq!(result.missing_required().count(), 0);
        assert!(
            result
                .missing_optional()
                .any(|entry| entry == ("btn_close", "IWN-061"))
        );
    }

    #[test]
    fn count_dialog_binds_controls_at_the_root_without_a_wrapper() {
        let profile = profile(&[], "");
        let children = [
            ("edit_trade", "entry"),
            ("area_trade_icon", "area"),
            ("String_PersonTradeEdit_Msg", "text"),
            ("btn_ok", "button"),
            ("btn_cancel", "button"),
        ]
        .into_iter()
        .map(|(id, kind)| fixture_control(id, kind))
        .collect::<String>();
        let root = written_fixture(&children);
        let result = expand(&profile, "count_dialog", 1, &root, &BTreeMap::new());
        assert_eq!(result.missing_required().count(), 0);
        assert_eq!(
            result.missing_optional().collect::<Vec<_>>(),
            [("base_tradeedit", "IWN-001")]
        );
        assert_eq!(resolved_path(&result, "edit_trade"), Some([0].as_slice()));

        let nested = fixture_control("base_tradeedit", "window")
            + &children.replace("[[root.children]]", "[[root.children.children]]");
        let root = written_fixture(&nested);
        let result = expand(&profile, "count_dialog", 1, &root, &BTreeMap::new());
        assert_eq!(result.missing_optional().count(), 0);
        assert_eq!(result.missing_required().count(), 0);
        assert_eq!(
            resolved_path(&result, "base_tradeedit/edit_trade"),
            Some([0, 0].as_slice())
        );
    }

    #[test]
    fn service_controls_follow_the_services_using_each_window() {
        let profile = profile(&[], "");
        let tables = BTreeMap::from([(
            "item_services".into(),
            table(
                "item_services",
                r#"
[[row]]
id=1
key='plain'
window='plain_service'
[[row]]
id=2
key='with_preview'
window='preview_service'
preview=true
text='required'
"#,
            ),
        )]);
        let root = fixture("");
        let plain = expand(&profile, "plain_service", 1, &root, &tables);
        assert!(plain.missing_required().any(|path| path == "btn_ok"));
        assert!(
            !plain
                .bindings
                .iter()
                .any(|entry| entry.path == "btn_review" || entry.path == "edit_name")
        );
        assert!(
            plain
                .missing_optional()
                .any(|entry| entry == ("btn_cancel", "IWN-001"))
        );
        let preview = expand(&profile, "preview_service", 1, &root, &tables);
        let missing: Vec<_> = preview.missing_required().collect();
        assert!(missing.contains(&"btn_review"));
        assert!(missing.contains(&"edit_name"));
        assert!(!missing.contains(&"btn_start"));
    }

    #[test]
    fn skill_tabs_are_required_for_the_playing_class_and_slot_count_is_required() {
        let profile = profile(
            &[
                (
                    "profile/skills.toml",
                    r#"
[window]
show=[
    {classes=[7], controls=['fixture_banner']},
    {classes=[8], controls=['fixture_other_banner']},
]
ids={fixture_other_banner='fixture_unavailable'}
"#,
                ),
                ("strings/en/skills.toml", "'skills.class.offer'='Fixture offer'"),
            ],
            "'skills'",
        );
        let tables = BTreeMap::from([(
            "skill_trees".into(),
            table(
                "skill_trees",
                r#"
[[row]]
id=1
label='fixture.first'
classes=[7]
button=0
[[row]]
id=2
label='fixture.second'
classes=[8]
button=1
"#,
            ),
        )]);
        let root = fixture("");
        let window = WindowTable::new(&profile, &tables);
        assert!(window.depends_on_class("skills"));
        assert!(window.depends_on_class("class_change"));
        assert!(!window.depends_on_class("hp_bar"));
        assert!(!window.depends_on_class("fixture_unknown"));
        let result = window.expand_for_class("skills", 2, Some(7), &root);
        let missing: Vec<_> = result.missing_required().collect();
        assert!(missing.contains(&"tab_0"));
        assert!(missing.contains(&"fixture_banner"));
        assert!(!missing.contains(&"fixture_other_banner"));
        assert!(!result.bindings.iter().any(|entry| entry.path == "tab_1"));
        assert!(missing.contains(&"page_points_1"));
        assert!(!missing.contains(&"page_points_2"));
        assert!(missing.contains(&"slot_5"));
        assert!(!missing.contains(&"slot_6"));
    }
    #[test]
    fn fold_mappings_are_checked_only_for_styles_selected_by_the_profile() {
        let profile = profile(
            &[(
                "profile/wkc.toml",
                r#"
[wkc.strip]
styles=['quest','notice']
foldable=[]
fold_carriers=['quest']
[wkc.windows.event_strip_quest.ids]
btn_fold='fixture_fold'
btn_unfold='fixture_unfold'
[wkc.windows.event_strip_notice.ids]
btn_fold='fixture_missing'
"#,
            )],
            "'wkc'",
        );
        let root = fixture(
            r#"
[[root.children]]
id='fixture_fold'
kind='button'
rect=[0,0,10,10]
[[root.children]]
id='fixture_unfold'
kind='button'
rect=[0,0,10,10]
"#,
        );
        let tree = LayoutTree::new(&root);
        let quest = foundation::expand(&tree, &profile, "event_strip_quest", 1, None);
        for path in ["btn_fold", "btn_unfold"] {
            assert!(quest.bindings.iter().any(|entry| entry.path == path
                && entry.requirement == Requirement::Required
                && entry.node.is_some()));
        }
        let notice = foundation::expand(&tree, &profile, "event_strip_notice", 1, None);
        assert!(
            !notice
                .bindings
                .iter()
                .any(|entry| matches!(entry.path.as_str(), "btn_fold" | "btn_unfold"))
        );
    }

    /// CSC-020: the status window with both clan pages registered, so the clan tab bindings are required.
    fn clan_tab_bindings(social: &str, children: &str) -> Expanded<Vec<usize>> {
        let registry = MemorySource::new().with(cs_formats::layout::registry::ASSET_ID, "[clan]\n[clan_alt]");
        let profile = profile_with_source(registry, &[("profile/social.toml", social)], "'social'");
        expand(
            &profile,
            "status",
            1,
            &written_fixture(children),
            &BTreeMap::new(),
        )
    }

    fn clan_tabs(extra: &str) -> String {
        fixture_control("btn_clan", "button") + &fixture_control("btn_knights", "button") + extra
    }

    const EMPTY_ACTIVE: &str =
        "clans.tab = {control='btn_clan', alt_control='btn_knights', active='', alt_active=''}";

    fn tab_binding<'a>(
        result: &'a Expanded<Vec<usize>>,
        path: &str,
    ) -> Option<&'a ExpandedBinding<Vec<usize>>> {
        result.bindings.iter().find(|entry| entry.path == path)
    }

    #[test]
    fn t_csc_020_empty_clan_tab_active_names_need_no_active_image() {
        // Q-1839: a profile naming no active images passes a layout that has none; the tabs stay required.
        let result = clan_tab_bindings(EMPTY_ACTIVE, &clan_tabs(""));
        assert!(!result.bindings.iter().any(|entry| entry.path.is_empty()));
        assert!(
            !result
                .missing_required()
                .any(|path| path.is_empty() || path.ends_with("_active")),
            "{:?}",
            result.missing_required().collect::<Vec<_>>()
        );
        for (path, index) in [("btn_clan", 0), ("btn_knights", 1)] {
            let tab = tab_binding(&result, path).unwrap();
            assert_eq!(tab.requirement, Requirement::Required);
            assert_eq!(tab.node.as_deref(), Some([index].as_slice()));
        }
        let missing: Vec<_> = clan_tab_bindings(EMPTY_ACTIVE, "")
            .missing_required()
            .map(str::to_owned)
            .collect();
        assert!(
            missing.iter().any(|path| path == "btn_clan") && missing.iter().any(|path| path == "btn_knights")
        );
    }

    #[test]
    fn t_csc_020_empty_clan_tab_active_leaves_a_present_control_unbound() {
        let children =
            fixture_control("btn_clan_active", "image") + &fixture_control("btn_knights_active", "image");
        let result = clan_tab_bindings(EMPTY_ACTIVE, &clan_tabs(&children));
        assert!(tab_binding(&result, "btn_clan_active").is_none());
        assert!(tab_binding(&result, "btn_knights_active").is_none());
        assert!(!result.bindings.iter().any(|entry| entry.path.is_empty()));
    }

    #[test]
    fn t_csc_020_absent_clan_tab_keeps_the_default_active_images() {
        let missing = clan_tab_bindings("", &clan_tabs(""));
        for path in ["btn_clan_active", "btn_knights_active"] {
            let binding = tab_binding(&missing, path).unwrap();
            assert_eq!(binding.requirement, Requirement::Required);
            assert_eq!(binding.kind, Kind::ButtonOrImage);
            assert!(missing.missing_required().any(|missing| missing == path));
        }
        let children =
            fixture_control("btn_clan_active", "image") + &fixture_control("btn_knights_active", "image");
        let found = clan_tab_bindings("", &clan_tabs(&children));
        assert_eq!(
            tab_binding(&found, "btn_clan_active").unwrap().node.as_deref(),
            Some([2].as_slice())
        );
        assert_eq!(
            tab_binding(&found, "btn_knights_active").unwrap().node.as_deref(),
            Some([3].as_slice())
        );
    }
}
