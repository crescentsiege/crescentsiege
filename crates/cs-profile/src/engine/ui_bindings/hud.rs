//! HUD-001 and HUD-002 ordered, typed control lookup.
use super::{Binding, Expanded, Kind, Requirement, Tree, child_path};
use crate::{
    Profile,
    engine::hud::{self, WindowRole},
};
use cs_formats::layout::NodeKind;
use std::collections::BTreeMap;

pub const VARIANTS: [&str; 2] = ["base_task00", "base_task01"];

#[derive(Debug)]
pub struct Lookup<'a, Id> {
    profile: &'a Profile,
    role: WindowRole,
    nation: u32,
    groups: Vec<Id>,
}

impl<'a, Id: Copy> Lookup<'a, Id> {
    pub fn new(
        profile: &'a Profile,
        role: WindowRole,
        tree: &impl Tree<Id = Id>,
        variant: Option<&str>,
    ) -> Self {
        Self::for_nation(profile, role, tree, variant, default_nation(profile))
    }

    pub fn for_nation(
        profile: &'a Profile,
        role: WindowRole,
        tree: &impl Tree<Id = Id>,
        variant: Option<&str>,
        nation: u32,
    ) -> Self {
        let mut groups = Vec::new();
        if let Some(root) = tree.root() {
            let mut discovered = vec![root];
            for selector in role.search(profile) {
                if selector.is_empty() || selector.eq_ignore_ascii_case("root") {
                    groups.push(root);
                    continue;
                }
                if VARIANTS.iter().any(|id| selector.eq_ignore_ascii_case(id))
                    && variant.is_none_or(|id| !selector.eq_ignore_ascii_case(id))
                {
                    continue;
                }
                let id = role.control_id_for_nation(profile, &selector, nation);
                let group = if id.contains('/') {
                    child_path(tree, root, id, is_group)
                } else {
                    discovered.iter().find_map(|&parent| {
                        child_path(tree, parent, id, |kind| {
                            is_group(kind)
                                || (role == WindowRole::Chat
                                    && selector == "edit0"
                                    && matches!(kind, NodeKind::Entry(_)))
                        })
                    })
                };
                if let Some(group) = group {
                    groups.push(group);
                    discovered.push(group);
                }
            }
        }
        Self {
            profile,
            role,
            nation,
            groups,
        }
    }

    pub fn find_text(&self, tree: &impl Tree<Id = Id>, canonical: &str) -> Option<Id> {
        self.find_kind(tree, canonical, |kind| matches!(kind, NodeKind::Text(_)))
    }

    pub fn find(&self, tree: &impl Tree<Id = Id>, canonical: &str) -> Option<Id> {
        self.find_kind(tree, canonical, |kind| expected_kind(canonical).matches(kind))
    }

    pub fn find_kind(
        &self,
        tree: &impl Tree<Id = Id>,
        canonical: &str,
        kind: impl Fn(&NodeKind) -> bool,
    ) -> Option<Id> {
        let remap = |path: &str| self.role.control_override(self.profile, path, self.nation);
        super::companion::resolve_path(
            tree,
            tree.root()?,
            || self.groups.iter().copied(),
            remap,
            canonical,
            &kind,
        )
    }
}

fn is_group(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Window { .. })
}

pub fn expected_kind(canonical: &str) -> Kind {
    let id = canonical
        .rsplit('/')
        .next()
        .unwrap_or(canonical)
        .to_ascii_lowercase();
    match id.as_str() {
        "area_hpbar" => Kind::WindowOrArea,
        "pro_target" => Kind::Progress,
        "scroll_alpha" => Kind::SliderOrScrollbar,
        "scroll" => Kind::Scrollbar,
        "edit0" | "edit_arg" => Kind::Entry,
        "list_item" | "list_commands" | "list_categories" => Kind::List,
        "text0" | "text_message" => Kind::TextOrList,
        _ if id.starts_with("txt_") || id.starts_with("text") || id.starts_with("str_") => Kind::Text,
        _ if id.starts_with("btn_") => Kind::Button,
        _ if id.starts_with("img_") => Kind::Image,
        _ if id.starts_with("progress") => Kind::Progress,
        _ if id.starts_with("base_") || id.starts_with("group_") => Kind::Window,
        _ if id.starts_with("area_") => Kind::Area,
        _ => Kind::Any,
    }
}

/// UIS-035A (Q-2408): the controls a list made of rows names, with the kind each must have: every row's label (a
/// text), button and group, its marks (Q-2482, of any kind), the selection image and `below` (Q-2578, of any kind).
pub fn row_list_controls(rows: &hud::ListRows) -> impl Iterator<Item = (&str, Kind)> {
    rows.rows
        .iter()
        .flat_map(|row| {
            [
                Some((row.label.as_str(), Kind::Text)),
                row.button.as_deref().map(|path| (path, Kind::Button)),
                row.group.as_deref().map(|path| (path, Kind::Window)),
            ]
            .into_iter()
            .chain(row.marks.values().map(|path| Some((path.as_str(), Kind::Any))))
        })
        .chain([
            rows.select.as_deref().map(|path| (path, Kind::Image)),
            rows.below.as_deref().map(|path| (path, Kind::Any)),
        ])
        .flatten()
        .filter(|(path, _)| !path.is_empty())
}

/// UIS-035A (Q-2408): each HUD window's bindings read as a list, by window.
pub(super) fn list_bindings() -> impl Iterator<Item = (&'static str, &'static str)> {
    WindowRole::ALL
        .iter()
        .filter(|role| role.skill_window().is_none() && **role != WindowRole::ExitMenu)
        .flat_map(|role| {
            role.canonical_ids()
                .iter()
                .filter(|path| expected_kind(path) == Kind::List)
                .map(move |path| (role.name(), *path))
        })
}

pub fn expand<T: Tree>(tree: &T, profile: &Profile, role: WindowRole) -> Expanded<T::Id> {
    expand_for_nation(tree, profile, role, default_nation(profile))
}

pub fn expand_for_nation<T: Tree>(
    tree: &T,
    profile: &Profile,
    role: WindowRole,
    nation: u32,
) -> Expanded<T::Id> {
    use Requirement::{Optional, Required, Run};
    if role == WindowRole::ExitMenu {
        return exit_menu_for_nation(tree, profile, nation);
    }
    let mut entries: BTreeMap<String, (Kind, Requirement)> = BTreeMap::new();
    for &path in role.canonical_ids() {
        let requirement = match path {
            "text_level" if role == WindowRole::TargetBar => Optional { rule: "HUD-054" },
            "Progress_HP_slow" | "Progress_HP_drop" | "Progress_HP_lasting" => Optional { rule: "HUD-021" },
            "img_mail_normal" | "img_mail_on" => Optional { rule: "HUD-057" },
            // HUD-032 (Q-1961): a status bar may hold the experience roles; the task bar's stay required.
            "progress_exp" | "progress_exp_tenth" | "str_exp" if role == WindowRole::HpBar => {
                Optional { rule: "HUD-032" }
            }
            "base_menu" | "btn_menu" | "btn_powerup" => Optional { rule: "HUD-033" },
            "base_chat" | "base_area" => Optional { rule: "HUD-106" },
            "base_option" | "base_msgwnd" => Optional { rule: "HUD-107" },
            _ if role == WindowRole::TaskBar
                && path
                    .strip_prefix("btn_")
                    .is_some_and(|id| id.parse::<u8>().is_ok()) =>
            {
                continue;
            }
            _ => Required,
        };
        entries.insert(path.into(), (expected_kind(path), requirement));
    }
    // HUD-052A (Q-2433): with frames, each frame, bar and the cover is needed, and `pro_target` is optional.
    if role == WindowRole::TargetBar
        && let Some(frame) = hud::target_frame(profile)
    {
        entries.insert(
            "pro_target".into(),
            (Kind::Progress, Optional { rule: "HUD-052A" }),
        );
        for path in &frame.frames {
            entries.insert(path.clone(), (Kind::Any, Required));
        }
        for row in &frame.bars {
            entries.insert(row.bar.clone(), (Kind::Progress, Required));
        }
        if let Some(cover) = &frame.cover {
            entries.insert(cover.clone(), (Kind::Any, Required));
        }
    }
    match role {
        WindowRole::Chat => {
            entries.extend(
                hud::chat_channels(profile)
                    .into_iter()
                    .flat_map(|row| row.button.into_iter().chain(row.filter_toggle))
                    .chain(hud::chat_tabs(profile).into_iter().map(|row| row.button))
                    // HUD-108A (Q-2405): the further buttons, as the task bar's.
                    .chain(hud::chat_buttons(profile).into_iter().map(|row| row.control))
                    .map(|path| (path, (Kind::Button, Required))),
            );
            entries.insert("btn_knights".into(), (Kind::Button, Optional { rule: "HUD-106" }));
        }
        WindowRole::TaskBar => {
            for path in hud::taskbar_buttons(profile)
                .into_iter()
                .map(|row| row.control)
                .chain(hud::level_up_blink(profile))
            {
                entries.insert(path, (Kind::Button, Required));
            }
            // HUD-031A (Q-2400): every experience control HUD-032 keeps up to date, looked up as the default ones.
            // HUD-035 (Q-2407): and every region of the ticker.
            for (paths, kind) in [
                (hud::taskbar_exp_bars(profile), Kind::Progress),
                (hud::taskbar_exp_texts(profile), Kind::Text),
                (hud::taskbar_notices(profile), Kind::Text),
            ] {
                for path in paths {
                    entries.entry(path).or_insert((kind, Required));
                }
            }
        }
        // HUD-109 (Q-2401): the information box's tab buttons, as the chat's.
        WindowRole::InfoBox => {
            entries.extend(
                hud::info_tabs(profile)
                    .into_iter()
                    .map(|row| (row.button, (Kind::Button, Required))),
            );
        }
        WindowRole::HpBar | WindowRole::TargetBar => {
            for layer in hud::vitals_layers(profile) {
                if !layer.control.is_empty() {
                    entries.entry(layer.control).or_insert((Kind::Progress, Required));
                }
            }
        }
        _ => {}
    }
    // UIS-035A (Q-2408): a list bound to rows of controls needs those controls instead of its list node.
    for list in hud::ROW_LISTS
        .iter()
        .filter(|(window, _)| *window == role.name())
        .flat_map(|(_, lists)| lists.iter())
    {
        if let Some(rows) = hud::list_rows(profile, role.name(), list) {
            entries.remove(*list);
            for (path, kind) in row_list_controls(&rows) {
                entries.insert(path.to_owned(), (kind, Required));
            }
        }
    }
    let variants: &[_] = if role == WindowRole::TaskBar {
        &[Some(VARIANTS[0]), Some(VARIANTS[1])]
    } else {
        &[None]
    };
    let lookups: Vec<_> = variants
        .iter()
        .map(|&variant| Lookup::for_nation(profile, role, tree, variant, nation))
        .collect();
    let resolve = |path: &str, kind: Kind| {
        lookups
            .iter()
            .find_map(|lookup| lookup.find_kind(tree, path, |node| kind.matches(node)))
    };
    // HUD-008 (Q-1672): whether the same search, of any kind, finds a control by this path. When `resolve` finds
    // none, every control found here has the wrong kind, so the binding is unresolved and reported `wrong kind`.
    let found_by_name = |path: &str| {
        lookups
            .iter()
            .any(|lookup| lookup.find_kind(tree, path, |_| true).is_some())
    };
    let mut result = Expanded::default();
    if role == WindowRole::TaskBar {
        let run = Binding::new("btn_{00..8}", Kind::Button, Run);
        for path in run.paths_with_mappings(
            0,
            |path| resolve(path, run.kind).is_some(),
            super::mapping_keys(role.ids(profile), nation),
        ) {
            if !entries.contains_key(&path) {
                let node = resolve(&path, run.kind);
                let found = node.is_some() || found_by_name(&path);
                result.push_found(path, run.kind, run.requirement, found, node);
            }
        }
    }
    for (path, (kind, requirement)) in entries {
        let node = resolve(&path, kind);
        let found = node.is_some() || found_by_name(&path);
        result.push_found(path, kind, requirement, found, node);
    }
    result.apply_mappings(|path| role.control_override(profile, path, nation));
    result
}

/// GST-165 and SET-050: the exit menu has three root buttons and an optional settings path.
pub fn exit_menu<T: Tree>(tree: &T, profile: &Profile) -> Expanded<T::Id> {
    exit_menu_for_nation(tree, profile, default_nation(profile))
}

pub fn exit_menu_for_nation<T: Tree>(tree: &T, profile: &Profile, nation: u32) -> Expanded<T::Id> {
    let mut result = Expanded::default();
    for (canonical, path) in ["btn_chr", "btn_exit", "btn_cancel", "btn_option"]
        .into_iter()
        .zip(crate::engine::ui::exit_menu_paths_for_nation(profile, nation))
    {
        let optional = canonical == "btn_option";
        if !path.is_empty() {
            let node = tree
                .root()
                .and_then(|root| child_path(tree, root, path, |kind| Kind::Button.matches(kind)));
            result.push(
                canonical,
                Kind::Button,
                if optional {
                    Requirement::Optional { rule: "SET-050" }
                } else {
                    Requirement::Required
                },
                node,
            );
        }
    }
    result
}

fn default_nation(profile: &Profile) -> u32 {
    profile
        .front_data()
        .creation
        .default_nation(profile)
        .unwrap_or_default()
}

const BOX_CONTROLS: [Binding<'static>; 7] = [
    Binding::new("message", Kind::Text, Requirement::Required),
    Binding::new("title", Kind::Text, Requirement::Optional { rule: "UIS-051" }),
    Binding::new("entry", Kind::Entry, Requirement::Optional { rule: "UIS-051" }),
    Binding::new("ok", Kind::Button, Requirement::Required),
    Binding::new("yes", Kind::Button, Requirement::Required),
    Binding::new("no", Kind::Button, Requirement::Required),
    Binding::new("cancel", Kind::Button, Requirement::Required),
];

/// UIS-051 roles in the order used by the client's box configuration.
pub fn message_box_paths(profile: &Profile) -> [String; 7] {
    BOX_CONTROLS.map(|binding| {
        crate::engine::front::screen_path(profile, "message_box", binding.pattern).unwrap_or_default()
    })
}

pub fn message_box<T: Tree>(tree: &T, profile: &Profile) -> Expanded<T::Id> {
    let mut result = Expanded::default();
    for (binding, path) in BOX_CONTROLS.into_iter().zip(message_box_paths(profile)) {
        if path.is_empty() {
            continue;
        }
        let candidate = tree.find(path.split('/'));
        let node = candidate.filter(|&id| tree.node(id).is_some_and(|node| binding.kind.matches(node.kind)));
        result.push(binding.pattern, binding.kind, binding.requirement, node);
    }
    result
}
