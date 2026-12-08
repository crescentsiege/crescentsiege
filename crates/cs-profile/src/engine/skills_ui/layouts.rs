//! Shared skill control lookup for the HUD and layout diagnostics (SKC-001, LAY-060).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{LayoutNode, NodeKind},
    table::{Table, Value},
};

use crate::{
    Entry, Problem, Profile, ProfileSchema, ProfileValue, RegisterError,
    engine::{
        items_ui::{
            WindowBindings,
            layouts::{find_binding, search_groups},
        },
        profile_fields::{array, map, read},
        ui_bindings::{Binding, Expanded, Kind, Requirement},
    },
};

use super::{CONTROL, FILE, Options, Rows, Settings, invalid};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Skills,
    ClassChange,
    Hotkeys,
}

impl Window {
    pub const SKILL_WINDOWS: &[Self] = &[Self::Skills, Self::ClassChange];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Skills => "skills",
            Self::ClassChange => "class_change",
            Self::Hotkeys => "hotkeys",
        }
    }

    pub(crate) const fn prefix(self) -> &'static str {
        match self {
            Self::Skills => "skills.window",
            Self::ClassChange => "skills.class_window",
            Self::Hotkeys => "hotkeys.window",
        }
    }

    fn keys(self) -> (String, String) {
        let prefix = self.prefix();
        (format!("{prefix}.ids"), format!("{prefix}.search"))
    }

    pub fn bindings(self, profile: &Profile) -> WindowBindings {
        let (ids, search) = self.keys();
        WindowBindings {
            ids: read(profile, &ids).unwrap_or_default(),
            search: read(profile, &search),
        }
    }
}

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    use crate::engine::hud::MAX_BINDINGS as MAX;
    for window in [Window::Skills, Window::ClassChange, Window::Hotkeys] {
        let (ids, search) = window.keys();
        schema.register(Entry::binding(
            &ids,
            map(CONTROL, CONTROL, MAX),
            ProfileValue::Record(BTreeMap::new()),
            "Canonical IDs mapped to layout control IDs.",
        ))?;
        schema.register(Entry::binding(
            &search,
            array(CONTROL, MAX),
            vec!["root"],
            "Ordered search path of groups for controls.",
        ))?;
    }
    Ok(())
}

pub(super) fn validate(profile: &Profile, problems: &mut Vec<Problem>) {
    use crate::engine::hud::valid_control_path;
    for window in [Window::Skills, Window::ClassChange, Window::Hotkeys] {
        let (ids, search) = window.keys();
        let bindings = window.bindings(profile);
        let mut seen = BTreeSet::new();
        for (canonical, control) in bindings.ids {
            if canonical.is_empty()
                || !valid_control_path(&canonical)
                || !valid_control_path(&control)
                || !seen.insert(canonical.to_ascii_lowercase())
            {
                invalid(
                    problems,
                    FILE,
                    &format!("{ids}.{canonical}"),
                    "invalid or repeated control path",
                );
            }
        }
        for (index, group) in bindings.search.into_iter().flatten().enumerate() {
            if !valid_control_path(&group) {
                invalid(
                    problems,
                    FILE,
                    &format!("{search}[{index}]"),
                    "invalid group path",
                );
            }
        }
    }
}

/// A layout's resolved canonical controls and missing expected IDs.
#[derive(Debug, Default, Clone)]
pub struct Bindings {
    pub controls: BTreeMap<String, Vec<usize>>,
    pub missing: BTreeSet<String>,
}

impl Bindings {
    pub fn control(&self, canonical: &str) -> Option<&[usize]> {
        self.controls
            .get(&canonical.to_ascii_lowercase())
            .map(Vec::as_slice)
    }
}

/// Resolve the skill and class windows with kind filtering and later-child precedence.
pub fn resolve(window: Window, profile: &Profile, root: &LayoutNode) -> Bindings {
    resolve_for(window, profile, root, None, None)
}

pub fn resolve_for(
    window: Window,
    profile: &Profile,
    root: &LayoutNode,
    class: Option<u16>,
    trees: Option<&Table>,
) -> Bindings {
    let expanded = expand(window, profile, root, class, trees);
    let missing: BTreeSet<_> = expanded.missing_required().map(str::to_ascii_lowercase).collect();
    let mut controls = BTreeMap::new();
    for entry in expanded.bindings {
        let canonical = entry.path.to_ascii_lowercase();
        if let Some(path) = entry.node
            && !missing.contains(&canonical)
        {
            controls.entry(canonical).or_insert(path);
        }
    }
    Bindings { controls, missing }
}

pub(crate) fn expand(
    window: Window,
    profile: &Profile,
    root: &LayoutNode,
    class: Option<u16>,
    trees: Option<&Table>,
) -> Expanded<Vec<usize>> {
    use Kind::{Area, Button, Text};
    use Requirement::{HideOnly, Required, Run};
    let binding = window.bindings(profile);
    let groups = search_groups(window.name(), root, &binding);
    let options = Options::from_profile(profile);
    let mut result = Expanded::default();
    let resolve = |canonical: &str, expected: Kind| {
        find_binding(root, &groups, &binding, canonical, |kind| {
            expected.matches(kind)
                && (expected != Area
                    || matches!(kind,
                        NodeKind::Area { area_kind } if options.slot_area_kind.as_ref().is_none_or(|wanted| wanted == area_kind)
                    ))
        })
    };
    let mut bind = |pattern: &str, kind, requirement| {
        let entry = Binding::new(pattern, kind, requirement);
        for canonical in entry.paths_with_mappings(
            0,
            |path| resolve(path, kind).is_some(),
            binding.ids.keys().map(String::as_str),
        ) {
            if !binding.id(&canonical).is_empty() {
                let node = resolve(&canonical, kind);
                result.push(canonical, kind, requirement, node);
            }
        }
    };
    match window {
        Window::Skills => {
            for id in ["points_free", "page_number"] {
                bind(id, Text, Required);
            }
            for id in ["prev", "next", "close"] {
                bind(id, Button, Required);
            }
            bind("page_points_{1..16}", Text, Run);
            bind("spend_{1..16}", Button, Run);
            let tabs: BTreeSet<_> = trees
                .into_iter()
                .flat_map(Table::rows)
                .filter(|row| match row.get("classes") {
                    Some(Value::List(classes)) if !classes.is_empty() => class.is_none_or(|class| {
                        classes
                            .iter()
                            .any(|value| *value == Value::UInt(u64::from(class)))
                    }),
                    _ => true,
                })
                .filter_map(|row| match row.get("button") {
                    Some(Value::UInt(button)) => Some(button),
                    _ => None,
                })
                .collect();
            for button in 0..32 {
                let mark = if tabs.contains(&button) {
                    Required
                } else {
                    HideOnly
                };
                bind(&format!("tab_{button}"), Button, mark);
            }
            // SKC-011 and SKC-013: the profile declares the number of skill cells per page.
            let slots = Settings::from_profile(profile).slots;
            bind(&format!("slot_{{0..{slots}}}"), Area, Required);
            bind(&format!("slot_name_{{0..{slots}}}"), Text, Required);
            // SKC-016: explicit tooltip rows require their controls. Unconfigured lines are layout-sized.
            let rows = Rows::from_profile(profile);
            if rows.tooltip_lines.is_empty() {
                bind("tip_{0..8}", Text, Run);
            } else {
                for line in rows.tooltip_lines {
                    bind(&line.control, Text, Required);
                }
            }
            let mut decorations = BTreeMap::new();
            for row in rows.show {
                let shown = class.is_none_or(|class| row.classes.contains(&class));
                for control in row.controls {
                    *decorations.entry(control).or_insert(false) |= shown;
                }
            }
            for (control, shown) in decorations {
                bind(
                    &control,
                    skill_kind(&control),
                    if shown { Required } else { HideOnly },
                );
            }
        }
        Window::ClassChange => {
            for id in ["message", "warning", "info"] {
                bind(id, Text, Required);
            }
            for id in ["ok", "cancel", "accept"] {
                bind(id, Button, Required);
            }
        }
        Window::Hotkeys => {}
    }
    result.apply_mappings(|path| {
        binding
            .ids
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(path))
            .map(|(_, mapped)| mapped.as_str())
    });
    result
}

fn skill_kind(path: &str) -> Kind {
    if ["prev", "next", "close"]
        .iter()
        .any(|id| path.eq_ignore_ascii_case(id))
        || path.starts_with("tab_")
        || path.starts_with("spend_")
    {
        Kind::Button
    } else if path.starts_with("slot_name_")
        || path.starts_with("tip_")
        || path.starts_with("page_points_")
        || ["points_free", "page_number"]
            .iter()
            .any(|id| path.eq_ignore_ascii_case(id))
    {
        Kind::Text
    } else if path.starts_with("slot_") {
        Kind::Area
    } else {
        Kind::Any
    }
}
