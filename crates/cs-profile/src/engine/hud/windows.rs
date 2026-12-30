use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::engine::profile_fields::{array, map, numeric_key, read, record};
use crate::engine::ui_bindings::{id_mapping, mapped_id};

pub const MAX_BINDINGS: u32 = 4096;

/// Validate a GST-012 lookup path, including the empty root or unused binding.
pub fn valid_control_path(path: &str) -> bool {
    path.is_empty() || (path.split('/').count() <= 16 && path.split('/').all(|part| !part.trim().is_empty()))
}
use crate::{
    Entry, Problem, ProblemKind, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType as V,
};

macro_rules! windows {
    ($($variant:ident, $name:literal, [$($search:literal),*], [$($control:literal),*];)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum WindowRole { $($variant,)* }

        impl WindowRole {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)* }
            }

            pub const fn default_search(self) -> &'static [&'static str] {
                match self { $(Self::$variant => &[$($search),*],)* }
            }

            pub const fn canonical_ids(self) -> &'static [&'static str] {
                match self { $(Self::$variant => &[$($control),*],)* }
            }
        }
    }
}

windows! {
    HpBar, "hp_bar", ["root", "group_minimap"], [
        "Progress_HP", "Progress_MSP", "Progress_HP_slow", "Progress_HP_drop", "Progress_HP_lasting",
        "Text_HP", "Text_MSP", "text_level", "text_id", "img_mail_normal", "img_mail_on", "group_minimap",
        "btn_maximize", "area_HPBar", "text_zoneid", "text_position", "progress_exp", "progress_exp_tenth", "str_exp"
    ];
    TaskBar, "task_bar", ["root", "base_task00", "base_task01", "base_right", "base_menu"], [
        "base_task00", "base_task01", "btn_change", "base_right", "btn_00", "btn_01", "btn_02", "btn_03",
        "btn_04", "btn_05", "btn_06", "btn_07", "img_bg", "progress_exp", "str_exp", "str_usernotice",
        "btn_powerup", "btn_menu", "base_menu"
    ];
    BuffBar, "buff_bar", ["root"], ["img_bar"];
    TargetBar, "target_bar", ["root"], [
        "text_target", "pro_target", "text_level", "Progress_HP_slow", "Progress_HP_drop", "Progress_HP_lasting"
    ];
    Chat, "chat", ["root", "base_chat", "edit0", "base_filter", "base_area", "base_option"], [
        "edit0", "text0", "str_Ch", "scroll", "btn_chat_lock", "btn_filter", "btn_option", "img_sizechange",
        "base_chat", "base_filter", "base_area", "base_option"
    ];
    InfoBox, "info_box", ["root", "base_msgwnd", "base_area", "base_option"], [
        "text_message", "scroll", "btn_msgwnd_lock", "btn_option", "img_sizechange", "base_msgwnd",
        "base_area", "base_option"
    ];
    TopNotice, "top_notice", ["root"], ["img_left", "img_right", "text_notice"];
    Minimap, "minimap", ["root", "Group_MiniMap", "Group_Toggle"], [
        "Img_MiniMap", "Img_MiniMapBackground", "Btn_ZoomIn", "Btn_ZoomOut", "btn_minimize",
        "btn_globalmap", "str_zoneid", "Text_Position", "scroll_alpha", "Group_MiniMap", "Group_Toggle"
    ];
    Resurrection, "resurrection", ["root"], ["List_item", "btn_ok"];
    WhisperOpen, "whisper_open", ["root"], [];
    WhisperFolded, "whisper_folded", ["root"], [];
    Notice, "notice", ["root"], ["txt_notice", "scroll", "txt_event_heading", "txt_event", "txt_tip", "btn_close"];
    CommandList, "command_list", ["root"], ["list_categories", "list_commands", "btn_close"];
    CommandPrompt, "command_prompt", ["root"], ["txt_command", "edit_arg", "btn_ok", "btn_cancel"];
    TaskBarSub, "task_bar_sub", ["root"], [];
    Help, "help", ["root"], [];
    WorldMap, "world_map", ["root"], [];
    Hotkeys, "hotkeys", ["root"], [];
    Skills, "skills", ["root"], [];
    ClassChange, "class_change", ["root"], [];
    ExitMenu, "exit_menu", ["root"], ["btn_chr", "btn_exit", "btn_cancel"];
}

impl WindowRole {
    /// The HUD windows world entry shows with no input (HUD-001), whatever the zone: the bars, the task bar, the
    /// hot keys, chat and the info box. The client's world entry and the viewer's HUD preview both take the set
    /// from here (ENG-160, Q-2220), so the two can't drift.
    pub const fn shown_on_entry(self) -> bool {
        matches!(
            self,
            Self::HpBar | Self::TaskBar | Self::Hotkeys | Self::Chat | Self::InfoBox
        )
    }

    /// The windows world entry shows with no input, in role order (a later one draws over an earlier one, UIS-024):
    /// [Self::shown_on_entry], and the minimap when `hud.minimap.start_visible` is set and the zone has a map
    /// (HUD-150). ENG-160 (Q-2220): the viewer's HUD preview draws this set by default.
    pub fn entry_set(profile: &Profile, zone_has_map: bool) -> Vec<Self> {
        let minimap = zone_has_map && super::HudSettings::from_profile(profile).minimap_start_visible;
        Self::ALL
            .iter()
            .copied()
            .filter(|role| role.shown_on_entry() || (minimap && *role == Self::Minimap))
            .collect()
    }

    pub fn skill_window(self) -> Option<crate::engine::skills_ui::Window> {
        use crate::engine::skills_ui::Window;
        match self {
            Self::Skills => Some(Window::Skills),
            Self::ClassChange => Some(Window::ClassChange),
            _ => None,
        }
    }

    fn key(self, field: &str) -> String {
        if let Some(window) = self.skill_window() {
            return format!("{}.{field}", window.prefix());
        }
        format!("hud.windows.{}.{field}", self.name())
    }

    /// Group selectors in search order. The task bar caller uses the currently shown variant.
    pub fn search(self, profile: &Profile) -> Vec<String> {
        read(profile, &self.key("search"))
            .unwrap_or_else(|| self.default_search().iter().map(|id| (*id).to_owned()).collect())
    }

    pub fn id_overrides(self, profile: &Profile) -> BTreeMap<String, String> {
        let nation = profile
            .front_data()
            .creation
            .default_nation(profile)
            .unwrap_or_default();
        self.entries(profile)
            .filter_map(|(key, value)| Some((key.to_owned(), mapped_id(value, nation)?.to_owned())))
            .collect()
    }

    pub(crate) fn ids(self, profile: &Profile) -> Option<&ProfileValue> {
        profile.get(&self.key("ids"))
    }

    fn entries(self, profile: &Profile) -> impl Iterator<Item = (&str, &ProfileValue)> {
        let exit = (self == Self::ExitMenu).then(|| {
            self.canonical_ids()
                .iter()
                .filter_map(move |&id| Some((id, profile.get(&self.key(&format!("ids.{id}")))?)))
        });
        let ids = match self.ids(profile) {
            Some(ProfileValue::Record(ids)) => Some(ids.iter().map(|(id, value)| (id.as_str(), value))),
            _ => None,
        };
        exit.into_iter().flatten().chain(ids.into_iter().flatten())
    }

    pub(crate) fn control_override<'a>(
        self,
        profile: &'a Profile,
        canonical: &str,
        nation: u32,
    ) -> Option<&'a str> {
        if self == Self::ExitMenu {
            return self
                .entries(profile)
                .find(|(id, _)| id.eq_ignore_ascii_case(canonical))
                .and_then(|(_, value)| mapped_id(value, nation));
        }
        id_mapping(self.ids(profile), canonical, nation)
    }

    pub fn control_id<'a>(self, profile: &'a Profile, canonical: &'a str) -> &'a str {
        let nation = profile
            .front_data()
            .creation
            .default_nation(profile)
            .unwrap_or_default();
        self.control_id_for_nation(profile, canonical, nation)
    }

    /// Use the canonical ID when there is no override for the selected nation.
    pub fn control_id_for_nation<'a>(self, profile: &'a Profile, canonical: &'a str, nation: u32) -> &'a str {
        self.control_override(profile, canonical, nation)
            .unwrap_or(canonical)
    }
}

/// UIS-035A (Q-2408): the list bindings shown in rows of controls so far, by window. Every window with a list binding
/// ([`list_bindings`](crate::engine::ui_bindings::list_bindings)) has `hud.windows.<window>.rows`; rows for a list
/// binding not named here are refused by name.
pub const ROW_LISTS: &[(&str, &[&str])] = &[
    ("friends", &["List_Friends", "List_Blocked"]),
    ("resurrection", &["List_item"]),
    ("warp_list", &["list_warps"]),
];

/// UIS-035A (Q-2408): the most rows a list of controls has.
pub const MAX_LIST_ROWS: u32 = 32;

/// UIS-035A (Q-2482): the most state marks a row names.
pub const MAX_ROW_MARKS: u32 = 8;

/// UIS-035A (Q-2408): one row of a list made of controls. Entry f + i is written into row i's `label`; a press in
/// `button`, or without one in the label, selects it; `group`, when given, is hidden with the row. Control paths.
/// `marks` (Q-2482), by state, the controls inside `group` of which the row shows only its entry's state's.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct ListRow {
    pub label: String,
    #[serde(default)]
    pub button: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub marks: BTreeMap<String, String>,
}

/// UIS-035A (Q-2408): a list binding bound to rows of ready controls instead of a list node, with `select`, an
/// image shown on the selected entry's row. `below` (Q-2578), a control of the window that follows the rows: each
/// fill moves it, with all it holds, to the left and the bottom of the last shown row.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ListRows {
    pub rows: Vec<ListRow>,
    #[serde(default)]
    pub select: Option<String>,
    #[serde(default)]
    pub below: Option<String>,
}

fn row_lists_key(window: &str) -> String {
    format!("hud.windows.{window}.rows")
}

/// UIS-035A (Q-2408): `hud.windows.<window>.rows.<list>`, when the window binds that list to rows. An empty `button`,
/// `group`, `select` or `below` (Q-2578) is none, and a mark with an empty path is no mark (Q-2482).
pub fn list_rows(profile: &Profile, window: &str, list: &str) -> Option<ListRows> {
    let mut rows: BTreeMap<String, ListRows> = read(profile, &row_lists_key(window))?;
    let mut binding = rows.remove(list)?;
    let none_if_empty = |path: &mut Option<String>| {
        if path.as_deref().is_some_and(str::is_empty) {
            *path = None;
        }
    };
    for row in &mut binding.rows {
        none_if_empty(&mut row.button);
        none_if_empty(&mut row.group);
        row.marks.retain(|_, path| !path.is_empty());
    }
    none_if_empty(&mut binding.select);
    none_if_empty(&mut binding.below);
    Some(binding)
}

fn row_lists_type(lists: usize) -> V {
    let row = record(
        &[("label", V::string(255))],
        &[
            ("button", V::string(255)),
            ("group", V::string(255)),
            ("marks", map(V::string(64), V::string(255), MAX_ROW_MARKS)),
        ],
    );
    map(
        V::string(255),
        record(
            &[("rows", V::list(row, 1, MAX_LIST_ROWS))],
            &[("select", V::string(255)), ("below", V::string(255))],
        ),
        lists as u32,
    )
}

pub(in crate::engine) fn remap_type() -> V {
    V::OneOf(vec![V::string(255), map(numeric_key(1, 255), V::string(255), 8)])
}

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    for role in WindowRole::ALL
        .iter()
        .filter(|role| role.skill_window().is_none())
    {
        schema.register(Entry::binding(
            &role.key("search"),
            array(V::string(255), MAX_BINDINGS),
            role.default_search().to_vec(),
            "Ordered group search path for HUD controls.",
        ))?;
        if *role != WindowRole::ExitMenu {
            schema.register(Entry::binding(
                &role.key("ids"),
                map(V::string(255), remap_type(), MAX_BINDINGS),
                ProfileValue::Record(BTreeMap::new()),
                "Canonical HUD control IDs mapped to shared or per-nation layout control IDs.",
            ))?;
        }
    }
    for (window, lists) in crate::engine::ui_bindings::list_bindings() {
        schema.register(Entry::binding(
            &row_lists_key(window),
            row_lists_type(lists.len()),
            ProfileValue::Record(BTreeMap::new()),
            "List bindings made of ready row controls: rows of label, button and group, the selection image, below.",
        ))?;
    }
    Ok(())
}

pub(super) fn validate(profile: &Profile, complete: bool, problems: &mut Vec<Problem>) {
    validate_row_lists(profile, problems);
    let nations = profile.front_data().creation.nation_ids();
    for role in WindowRole::ALL
        .iter()
        .filter(|role| role.skill_window().is_none())
    {
        let invalid = |key: &str, message: &str| {
            Problem::key(
                super::FILE,
                &format!("windows.{}.{key}", role.name()),
                ProblemKind::Invalid(message.into()),
            )
        };
        for (i, id) in role.search(profile).iter().enumerate() {
            if !valid_control_path(id) {
                problems.push(invalid(&format!("search[{i}]"), "invalid group path"));
            }
        }
        let mut seen = BTreeSet::new();
        for (key, value) in role.entries(profile) {
            let field = format!("ids.{key}");
            if key.is_empty() || !valid_control_path(key) || !seen.insert(key.to_ascii_lowercase()) {
                problems.push(invalid(&field, "invalid or repeated control path"));
            }
            match value {
                ProfileValue::Record(overrides) => {
                    for (nation, value) in overrides {
                        let field = format!("{field}.{nation}");
                        if complete && !nation.parse::<u32>().is_ok_and(|id| nations.contains(&id)) {
                            problems.push(invalid(&field, "unknown nation ID"));
                        }
                        if let ProfileValue::Str(path) = value
                            && !valid_control_path(path)
                        {
                            problems.push(invalid(&field, "invalid control path"));
                        }
                    }
                }
                ProfileValue::Str(path) if !valid_control_path(path) => {
                    problems.push(invalid(&field, "invalid control path"));
                }
                _ => {}
            }
        }
    }
}

/// UIS-035A (Q-2408): a window's rows bind only its own list bindings, by control paths; every row has a label. A
/// list binding not yet shown in rows ([`ROW_LISTS`]) is refused by name. A row's marks (Q-2482) are named states
/// with paths inside the row's `group`, so a row with marks needs one. `below` (Q-2578) is a control path too; whether
/// the rows make one column is a matter of the layout, which the client checks.
fn validate_row_lists(profile: &Profile, problems: &mut Vec<Problem>) {
    for (window, lists) in crate::engine::ui_bindings::list_bindings() {
        let Some(ProfileValue::Record(bindings)) = profile.get(&row_lists_key(window)) else {
            continue;
        };
        for list in bindings.keys() {
            let key = format!("windows.{window}.rows.{list}");
            let invalid = |field: &str, message: &str| {
                Problem::key(
                    super::FILE,
                    &format!("{key}{field}"),
                    ProblemKind::Invalid(message.into()),
                )
            };
            if !lists.contains(list.as_str()) {
                problems.push(invalid("", "not a list binding of this window"));
                continue;
            }
            if !ROW_LISTS
                .iter()
                .any(|(served, bindings)| *served == window && bindings.contains(&list.as_str()))
            {
                problems.push(invalid(
                    "",
                    &format!("rows are not supported yet for the list {list} of the window {window}"),
                ));
                continue;
            }
            let Some(binding) = list_rows(profile, window, list) else {
                continue;
            };
            for (i, row) in binding.rows.iter().enumerate() {
                if row.label.is_empty() || !valid_control_path(&row.label) {
                    problems.push(invalid(&format!(".rows[{i}].label"), "invalid control path"));
                }
                for (field, path) in [("button", &row.button), ("group", &row.group)] {
                    if path.as_deref().is_some_and(|path| !valid_control_path(path)) {
                        problems.push(invalid(&format!(".rows[{i}].{field}"), "invalid control path"));
                    }
                }
                for (state, path) in &row.marks {
                    let field = format!(".rows[{i}].marks.{state}");
                    if state.trim().is_empty() {
                        problems.push(invalid(&field, "empty state"));
                    } else if !valid_control_path(path) {
                        problems.push(invalid(&field, "invalid control path"));
                    } else if !row.group.as_deref().is_some_and(|group| inside(group, path)) {
                        problems.push(invalid(&field, "a mark must be a control inside the row's group"));
                    }
                }
            }
            for (field, path) in [(".select", &binding.select), (".below", &binding.below)] {
                if path.as_deref().is_some_and(|path| !valid_control_path(path)) {
                    problems.push(invalid(field, "invalid control path"));
                }
            }
        }
    }
}

/// Whether the control path `path` names a control inside `group`: the group's path, compared as control IDs are
/// (ASCII case ignored), followed by more.
fn inside(group: &str, path: &str) -> bool {
    let group: Vec<_> = group.split('/').collect();
    let path: Vec<_> = path.split('/').collect();
    path.len() > group.len()
        && group
            .iter()
            .zip(&path)
            .all(|(group, path)| group.to_lowercase() == path.to_lowercase())
}
