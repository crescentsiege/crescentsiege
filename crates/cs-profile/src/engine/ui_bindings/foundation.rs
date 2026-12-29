//! NPC, quest, party, and helper window bindings (NQP-001, HLP-001, BLC-001, WKC-001).
use super::{Expanded, Kind, Requirement, Tree, find_control};
use crate::{
    Profile, ProfileValue,
    engine::{
        hud::{TaskbarButton, WindowRole},
        profile_fields::read,
    },
};
use cs_formats::{
    layout::registry::WindowRegistry,
    table::{Table, Value},
};
use std::{borrow::Cow, collections::BTreeSet};

// NPC dialogue and prompts (NQP-020 to NQP-027).
const DIALOGUE: &[WindowSpec] = &[
    WindowSpec::descendants(
        "npc_dialogue",
        &[
            "txt_title",
            "img_npc",
            "txt_talk",
            "scroll_bar",
            "img_bottom",
            "btn_close",
        ],
        &[(0, 1, &["group_{}", "btn_normal_{}"])],
    ),
    WindowSpec::descendants(
        "npc_dialogue_menu",
        &[
            "txt_title",
            "img_npc",
            "txt_talk",
            "scroll",
            "img_bottom",
            "btn_close",
        ],
        &[(0, 13, &["group_menu_{}", "btn_{}"])],
    ),
    WindowSpec::descendants(
        "quest_popup",
        &["img_npc", "txt_talk", "txt_talk_ext", "btn_0", "btn_1"],
        &[],
    ),
    WindowSpec::descendants(
        "npc_prompt",
        &["txt_title", "txt_message", "edit_value", "btn_ok", "btn_cancel"],
        &[],
    ),
];

/// The anchor of the viewer's shared requirement and reward rows (NQP-044), which sections replace (NQP-044A).
const VIEWER_GROUP: &str = "group_{}";

// Quest records, viewer, map, rewards and completion (NQP-040 to NQP-047).
const QUESTS: &[WindowSpec] = &[
    WindowSpec::descendants(
        "quest_viewer",
        &[
            "img_npc",
            "btn_npc",
            "txt_title",
            "txt_note",
            "scroll",
            "group_middle",
            "group_bottom",
            "group_bottom/btn_menu_0",
            "group_bottom/btn_menu_1",
            "group_bottom/btn_accept",
            "group_bottom/btn_giveup",
            "group_bottom/btn_close",
            "btn_hide",
        ],
        &[
            (
                0,
                3,
                &[
                    VIEWER_GROUP,
                    "group_{}/area_needs_{}",
                    "group_{}/txt_needs_count_{}",
                    "group_{}/txt_needs_first_{}",
                    "group_{}/txt_needs_second_{}",
                    "group_{}/btn_needs_{}",
                    "group_{}/area_return_{}",
                    "group_{}/txt_return_first_{}",
                    "group_{}/txt_return_second_{}",
                    "group_{}/btn_return_{}",
                ],
            ),
            (1, 4, &["img_tag_{}", "img_shade_{}"]),
        ],
    ),
    WindowSpec::descendants(
        "quest_map",
        &[
            "img_npc",
            "txt_talk",
            "scroll_bar",
            "img_map",
            "img_point",
            "txt_map_desc",
            "btn_back",
            "btn_close",
        ],
        &[],
    ),
    WindowSpec::descendants(
        "quest_reward",
        &["group_bottom", "btn_close"],
        &[(
            0,
            3,
            &[
                "group_{}",
                "group_{}/area_{}",
                "group_{}/txt_first_{}",
                "group_{}/txt_second_{}",
            ],
        )],
    ),
    WindowSpec::descendants(
        "quest_complete",
        &["txt_title", "group_top", "group_base"],
        &[(0, 9, &["group_{}", "group_{}/txt_msg_{}", "group_{}/img_msg_{}"])],
    ),
];

// Quest tracking, helper events and quest notices (NQP-049 to NQP-053); the tracker's fold templates, title button,
// pages and background (NQP-049A, optional: [TRACKER_OPTIONAL]).
const QUEST_HELPER: &[WindowSpec] = &[WindowSpec::descendants(
    "quest_tracker",
    &[
        "bar_title",
        "str_title",
        "btn_mini",
        "btn_max",
        "btn_close",
        "bar_list",
        "txt_line",
        "btn_line_title",
        "img_middle",
        "img_bottom",
        "btn_line_open",
        "btn_line_close",
        "btn_line_quest",
        "bar_page",
        "btn_page_prev",
        "btn_page_next",
        "text_page",
        "btn_back",
        "img_back",
    ],
    &[],
)];

/// NQP-049A (Q-2545): the tracker's optional controls. The rows are drawn without any fold button, so
/// `btn_line_title` is optional too: a layout may have `btn_line_open` and `btn_line_close` in its place, or none.
pub const TRACKER_OPTIONAL: &[&str] = &[
    "btn_line_title",
    "btn_line_open",
    "btn_line_close",
    "btn_line_quest",
    "bar_page",
    "btn_page_prev",
    "btn_page_next",
    "text_page",
    "btn_back",
    "img_back",
];

// Party members, invites and vitals (NQP-060 to NQP-069).
const PARTY: &[WindowSpec] = &[WindowSpec::descendants(
    "party",
    &["btn_party"],
    &[(
        0,
        63,
        &[
            "static_name_{}",
            "progress_hp_{}",
            "progress_mp_{}",
            "area_{}",
            "btn_up_{}",
            "btn_down_{}",
            "class_{}",
        ],
    )],
)];

// Party recruitment board and join requests (NQP-070 to NQP-075).
const PARTY_BOARD: &[WindowSpec] = &[
    WindowSpec::descendants(
        "party_board",
        &[
            "btn_kind",
            "text_kind",
            "list_kind",
            "btn_zone",
            "text_zone",
            "list_zone",
            "btn_level",
            "text_level",
            "list_level",
            "btn_search",
            "btn_refresh",
            "btn_page_down",
            "btn_page_up",
            "string_page",
            "btn_auto",
            "btn_invite",
            "btn_whisper",
            "btn_register",
            "btn_cancel",
            "btn_edit",
            "btn_close",
            "btn_exit",
        ],
        &[],
    ),
    WindowSpec::descendants(
        "board_party_dialog",
        &["edit_message", "btn_ok", "btn_cancel"],
        &[(0, 31, &["btn_class_{}"])],
    ),
    WindowSpec::descendants(
        "board_seeker_dialog",
        &["edit_message", "btn_ok", "btn_cancel"],
        &[],
    ),
    WindowSpec::descendants("party_ask_bar", &["txt_name", "btn_bar", "btn_open"], &[]),
    WindowSpec::descendants("party_ask", &["text_msg", "btn_ok", "btn_cancel"], &[]),
];

// Warp selection and zone object interactions (NQP-010 to NQP-013, NQP-032); a destination's picture and levels
// (NQP-032A, optional).
const WARP_OBJECTS: &[WindowSpec] = &[WindowSpec::descendants(
    "warp_list",
    &[
        "list_warps",
        "txt_notice",
        "btn_ok",
        "btn_cancel",
        "img_picture",
        "txt_levels",
    ],
    &[],
)];

// Stat reset quote and confirmation (NQP-031).
const STAT_RESET: &[WindowSpec] = &[WindowSpec::descendants(
    "reset_bill",
    &["string_gold", "string_info", "btn_ok", "btn_cancel"],
    &[],
)];

// Journal and task bars (NQP-048, HLP-001, HLP-010 to HLP-026).
const JOURNAL: &[WindowSpec] = &[
    WindowSpec::descendants(
        "helper",
        &[
            "txt_talk",
            "img_portrait",
            "btn_close",
            "tree_list",
            "txt_default",
            "txt_quest_count",
            "edit_level",
            "btn_check",
            "btn_up",
            "btn_down",
            "text_page",
            "tree_help",
            "txt_help",
            "edit_find",
            "txt_back",
            "btn_modes_open",
            "btn_modes_close",
            "group_modes",
            "btn_mode_level",
            "btn_mode_place",
            "btn_mode_name",
            "group_matches",
            "list_matches",
            "edit_page",
            "text_hint",
        ],
        &[(
            0,
            9,
            &["btn_title{}", "text_guide{}", "text_lvexp_{}", "btn_select_{}"],
        )],
    ),
    WindowSpec::paths("task_bar", &["base_menu", "btn_menu"], &[])
        .with_search(WindowRole::TaskBar.default_search()),
    WindowSpec::paths("task_bar_sub", &["base_head", "img_head_strip"], &[]),
];

/// NQP-048 (Q-2501): the guide's search modes, its list of matches and its page entry, and the entry's hint
/// (Q-2525), used only when bound.
pub const GUIDE_SEARCH: &[&str] = &[
    "btn_modes_open",
    "btn_modes_close",
    "group_modes",
    "btn_mode_level",
    "btn_mode_place",
    "btn_mode_name",
    "group_matches",
    "list_matches",
    "edit_page",
    "text_hint",
];

// Service help list and page (HLP-030 to HLP-036).
const SERVICE_HELP: &[WindowSpec] = &[WindowSpec::paths(
    "help",
    &[
        "grp_page",
        "grp_page/txt_title",
        "grp_page/area_body",
        "grp_page/scroll",
        "grp_page/btn_list",
        "grp_page/btn_return",
        "grp_page/btn_close",
        "grp_list",
        "grp_list/txt_heading",
        "grp_list/btn_prev",
        "grp_list/btn_next",
        "grp_list/btn_close",
    ],
    &[(0, 15, &["grp_list/btn_row_{}", "grp_list/txt_row_{}"])],
)];

// Command list and argument prompt (HLP-040 to HLP-043).
const COMMANDS: &[WindowSpec] = &[
    WindowSpec::paths(
        "command_list",
        &["list_categories", "list_commands", "btn_close"],
        &[],
    ),
    WindowSpec::paths(
        "command_prompt",
        &["edit_arg", "txt_command", "btn_ok", "btn_cancel"],
        &[],
    ),
];

// Server notice and event lines (HLP-050 to HLP-053).
const NOTICE: &[WindowSpec] = &[WindowSpec::paths(
    "notice",
    &[
        "txt_notice",
        "scroll",
        "txt_event_heading",
        "txt_event",
        "txt_tip",
        "btn_close",
    ],
    &[],
)];

// World map and local notes (HLP-060 to HLP-076).
const WORLD_MAP: &[WindowSpec] = &[
    WindowSpec::paths(
        "world_map",
        &[
            "btn_close",
            "txt_page",
            "btn_page_list",
            "grp_page_list",
            "grp_page_list/list_pages",
            "btn_finder",
            "txt_finder",
            "grp_finder",
            "grp_finder/scroll",
            "area_notes",
            "grp_note_edit",
            "grp_note_edit/edit_note",
            "grp_note_edit/btn_kind",
            "grp_note_edit/btn_save",
            "grp_note_edit/btn_revise",
            "grp_note_edit/btn_send",
            "grp_note_edit/btn_cancel",
            "grp_note_edit/btn_delete",
            "grp_note_edit/btn_close_edit",
            "grp_kind",
            "grp_note_tip",
            "grp_note_tip/txt_note",
            "grp_msg",
            "grp_msg/txt_msg",
            "grp_msg/btn_msg_ok",
        ],
        &[(0, 31, &["grp_finder/txt_find_{}"])],
    ),
    WindowSpec::paths(
        "minimap",
        &["grp_note_tip", "grp_note_tip/txt_note", "area_notes"],
        &[],
    ),
];

// End screen artwork (BLC-020 and BLC-021).
const END_SCREEN: &[WindowSpec] = &[WindowSpec::descendants("end_screen", &[], &[])];
const STORY_WINDOWS: &[WindowSpec] = &[
    WindowSpec::descendants("story_top", &["img_background", "str_story"], &[]),
    WindowSpec::descendants("story_middle", &["img_left", "img_right", "str_intro"], &[]),
    WindowSpec::descendants(
        "story_bottom",
        &["img_background", "txt_skip"],
        &[(0, 1, &["btn_{}", "img_{}"])],
    ),
];

const EVENT_WINDOWS: &[WindowSpec] = &[WindowSpec::descendants(
    "event_content",
    &["text_content", "scroll"],
    &[],
)];
pub const STRIP_PREFIX: &str = "event_strip_";
const STRIP_STYLE: WindowSpec = WindowSpec::descendants(
    STRIP_PREFIX,
    &[
        "btn_item",
        "btn_item/text_normal",
        "btn_item/text_down",
        "btn_item/text_on",
        "btn_item/text_disable",
        "btn_unfold",
        "btn_fold",
    ],
    &[],
);

const WINDOWS: &[&[WindowSpec]] = &[
    DIALOGUE,
    QUESTS,
    QUEST_HELPER,
    PARTY,
    PARTY_BOARD,
    WARP_OBJECTS,
    STAT_RESET,
    JOURNAL,
    SERVICE_HELP,
    COMMANDS,
    NOTICE,
    WORLD_MAP,
    STORY_WINDOWS,
    END_SCREEN,
    EVENT_WINDOWS,
];

type ControlRun = (u8, u8, &'static [&'static str]);

struct WindowSpec {
    name: &'static str,
    controls: &'static [&'static str],
    runs: &'static [ControlRun],
    search_descendants: bool,
    groups: &'static [&'static str],
}

impl WindowSpec {
    const fn paths(
        name: &'static str,
        controls: &'static [&'static str],
        runs: &'static [ControlRun],
    ) -> Self {
        Self {
            name,
            controls,
            runs,
            search_descendants: false,
            groups: &[],
        }
    }

    const fn descendants(
        name: &'static str,
        controls: &'static [&'static str],
        runs: &'static [ControlRun],
    ) -> Self {
        Self {
            search_descendants: true,
            ..Self::paths(name, controls, runs)
        }
    }

    const fn with_search(self, groups: &'static [&'static str]) -> Self {
        Self { groups, ..self }
    }

    // HUD helpers, the journal (HLP-001, Q-1672) and party controls enforce kinds when they bind.
    // Other descendant lookups are also used for generic visibility and placement.
    fn checks_kind(&self) -> bool {
        matches!(
            self.name,
            "task_bar"
                | "task_bar_sub"
                | "help"
                | "notice"
                | "command_list"
                | "command_prompt"
                | "world_map"
                | "minimap"
                | "helper"
                | "party"
                | "party_board"
                | "board_party_dialog"
                | "board_seeker_dialog"
                | "party_ask_bar"
                | "party_ask"
        )
    }

    fn hud_role(&self) -> Option<crate::engine::hud::WindowRole> {
        use crate::engine::hud::WindowRole;
        match self.name {
            "task_bar" => Some(WindowRole::TaskBar),
            "task_bar_sub" => Some(WindowRole::TaskBarSub),
            "help" => Some(WindowRole::Help),
            "notice" => Some(WindowRole::Notice),
            "command_list" => Some(WindowRole::CommandList),
            "command_prompt" => Some(WindowRole::CommandPrompt),
            "world_map" => Some(WindowRole::WorldMap),
            "minimap" => Some(WindowRole::Minimap),
            _ => None,
        }
    }

    fn remap<'a>(
        &self,
        binding: Option<&'a ProfileValue>,
        profile: &'a Profile,
        path: &str,
        nation: u32,
    ) -> Option<&'a str> {
        super::id_mapping(binding.and_then(|value| field(value, "ids")), path, nation)
            .or_else(|| self.hud_role()?.control_override(profile, path, nation))
            .or_else(|| self.screen_mapping(binding, profile, path))
    }

    /// GST-012 and NQP-001: a role of a window that is also a front-end screen (the journal's `tree_help`,
    /// `txt_help`, `edit_find` and `txt_back`) takes its `profile/ui/screens.toml` path when the window's `ids` has
    /// no entry for it. The `ids` entry decides first, so the two maps never combine for one control.
    fn screen_mapping<'a>(
        &self,
        binding: Option<&ProfileValue>,
        profile: &'a Profile,
        path: &str,
    ) -> Option<&'a str> {
        if super::has_id_entry(binding.and_then(|value| field(value, "ids")), path) {
            return None;
        }
        crate::engine::front::screen_mapping(profile, self.name, path)
    }

    fn control<T: Tree>(
        &self,
        tree: &T,
        root: T::Id,
        canonical: &str,
        binding: Option<&ProfileValue>,
        profile: &Profile,
        nation: u32,
    ) -> Option<T::Id> {
        let ids = binding.and_then(|value| field(value, "ids"));
        let mapped = |path: &str| super::id_mapping(ids, path, nation);
        let remap = |path: &str| self.remap(binding, profile, path, nation);
        if self.name == STRIP_PREFIX
            && mapped(canonical).is_none()
            && let Some((button, label)) = canonical.split_once('/')
            && mapped(label).is_none_or(|id| !id.contains('/'))
        {
            let parent = self.control(tree, root, button, binding, profile, nation)?;
            let label = mapped(label).unwrap_or(label);
            return (!label.is_empty())
                .then(|| find_descendant(tree, parent, label))
                .flatten();
        }
        if let Some(path) = self.screen_mapping(binding, profile, canonical) {
            // GST-012: a path from the window's root, each step a direct child; the empty path is absent.
            return (!path.is_empty())
                .then(|| tree.find_from(root, path.split('/')))
                .flatten();
        }
        let search = binding.and_then(|value| field(value, "search"));
        let hud_search = self.hud_role().map(|role| role.search(profile));
        let groups: Vec<_> = match search {
            Some(ProfileValue::List(paths)) => paths.iter().filter_map(profile_str).collect(),
            _ if self.name != "task_bar" => hud_search.as_ref().map_or_else(
                || self.groups.to_vec(),
                |groups| groups.iter().map(String::as_str).collect(),
            ),
            _ => self.groups.to_vec(),
        };
        let roots: Vec<_> = if groups.is_empty() {
            vec![root]
        } else {
            groups
                .into_iter()
                .filter_map(|group| {
                    if group == "root" {
                        Some(root)
                    } else {
                        let path = remap(group).unwrap_or(group);
                        find_control(tree, [root], path.split('/'))
                    }
                })
                .collect()
        };
        if self.search_descendants && !canonical.contains('/') {
            let id = remap(canonical).unwrap_or(canonical);
            if !id.is_empty() && !id.contains('/') {
                return roots.into_iter().find_map(|root| find_descendant(tree, root, id));
            }
        }
        super::companion::resolve_path(tree, root, || roots.iter().copied(), remap, canonical, &|_| true)
    }
}

fn canonical_kind(window: &str, canonical: &str) -> Kind {
    let role = canonical.rsplit('/').next().unwrap_or(canonical);
    if window == "help" && role == "area_body" {
        return Kind::Text;
    }
    match role {
        "scroll" if window == "event_content" => Kind::SliderOrScrollbar,
        "scroll" | "scroll_bar" => Kind::Scrollbar,
        "bar_title" | "bar_list" => Kind::Window,
        _ if role.starts_with("tree_") => Kind::Tree,
        _ if role.starts_with("grp_") || role.starts_with("base_") => Kind::Window,
        _ if role.starts_with("btn_") => Kind::Button,
        _ if window == "quest_viewer" && (role.starts_with("img_tag_") || role.starts_with("img_shade_")) => {
            Kind::Any
        }
        _ if role.starts_with("img_") => Kind::Image,
        _ if role.starts_with("txt_")
            || role.starts_with("text_")
            || role.starts_with("string_")
            || role.starts_with("str_") =>
        {
            Kind::Text
        }
        _ if role.starts_with("progress_") => Kind::Progress,
        _ if role.starts_with("static_name_") => Kind::Static,
        _ if role.starts_with("class_") => Kind::Area,
        _ if role.starts_with("list_") => Kind::List,
        _ if role.starts_with("edit_") => Kind::Entry,
        _ if role.starts_with("area_") => Kind::Area,
        _ => Kind::Any,
    }
}

fn specs(registry: &WindowRegistry) -> impl Iterator<Item = (&str, &'static WindowSpec)> {
    WINDOWS
        .iter()
        .flat_map(|group| group.iter().map(|spec| (spec.name, spec)))
        .chain(
            registry
                .keys()
                .filter(|name| name.starts_with(STRIP_PREFIX) && name.len() > STRIP_PREFIX.len())
                .map(|name| (name.as_str(), &STRIP_STYLE)),
        )
}

/// UIS-035A (Q-2408): each window's fixed bindings read as a list, by window.
pub(super) fn list_bindings() -> impl Iterator<Item = (&'static str, &'static str)> {
    WINDOWS.iter().flat_map(|group| group.iter()).flat_map(|spec| {
        spec.controls
            .iter()
            .filter(move |path| !path.contains('{') && canonical_kind(spec.name, path) == Kind::List)
            .map(move |path| (spec.name, *path))
    })
}

pub fn window_names(registry: &WindowRegistry) -> impl Iterator<Item = &str> {
    specs(registry).map(|(name, _)| name)
}

pub fn resolve_control<T: Tree>(profile: &Profile, tree: &T, window: &str, role: &str) -> Option<T::Id> {
    let nation = profile
        .front_data()
        .creation
        .default_nation(profile)
        .unwrap_or_default();
    resolve_control_for_nation(profile, tree, window, role, nation)
}

pub fn resolve_control_for_nation<T: Tree>(
    profile: &Profile,
    tree: &T,
    window: &str,
    role: &str,
    nation: u32,
) -> Option<T::Id> {
    let spec = spec(window)?;
    let binding = control_binding(profile, window);
    let node = spec.control(tree, tree.root()?, role, binding, profile, nation)?;
    (!spec.checks_kind() || canonical_kind(window, role).matches(tree.node(node)?.kind)).then_some(node)
}

pub fn control_binding<'a>(profile: &'a Profile, name: &str) -> Option<&'a ProfileValue> {
    let group = if name == "end_screen" {
        "blc.windows"
    } else if name == "event_content" || name.starts_with(STRIP_PREFIX) {
        "wkc.windows"
    } else {
        "nqp.windows"
    };
    profile.get(group).and_then(|windows| field(windows, name))
}

fn find_descendant<T: Tree>(tree: &T, root: T::Id, id: &str) -> Option<T::Id> {
    find_control(tree, [root], [id]).or_else(|| {
        tree.node(root)?
            .children()
            .iter()
            .rev()
            .find_map(|&child| find_descendant(tree, child, id))
    })
}

fn indexed_id(pattern: &str, index: u8) -> String {
    if pattern.contains("{:02}") {
        pattern.replace("{:02}", &format!("{index:02}"))
    } else {
        pattern.replace("{}", &index.to_string())
    }
}

pub fn field<'a>(value: &'a ProfileValue, name: &str) -> Option<&'a ProfileValue> {
    let ProfileValue::Record(fields) = value else {
        return None;
    };
    fields.get(name)
}

pub fn profile_str(value: &ProfileValue) -> Option<&str> {
    let ProfileValue::Str(value) = value else {
        return None;
    };
    Some(value)
}

pub fn columns(profile: &Profile) -> impl Iterator<Item = (&str, u8)> {
    profile
        .list("nqp.board.columns")
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let content = field(row, "content").and_then(profile_str)?;
            let ProfileValue::Int(first) = field(row, "first")? else {
                return None;
            };
            Some((content, u8::try_from(*first).ok()?))
        })
}

/// NQP-044A (Q-2409): one of the viewer's sections, its heading and the groups its entries fill, `per_group` to a
/// group. Control paths.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct ViewerSection {
    pub heading: String,
    pub groups: Vec<String>,
    pub per_group: u8,
}

impl ViewerSection {
    /// The group of the `index`-th entry, `None` past the last group.
    #[must_use]
    pub fn group(&self, index: usize) -> Option<&str> {
        self.groups
            .get(index / usize::from(self.per_group.max(1)))
            .map(String::as_str)
    }

    /// How many entries the section shows at most.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.groups.len() * usize::from(self.per_group.max(1))
    }
}

/// NQP-044A (Q-2409): `nqp.viewer.sections`, the requirements and the rewards in sections of their own.
#[derive(Debug, Clone, serde::Deserialize, PartialEq, Eq)]
pub struct ViewerSections {
    pub needs: ViewerSection,
    pub rewards: ViewerSection,
}

/// The controls of the N-th requirement (NQP-044), under its group.
pub const VIEWER_NEED_CONTROLS: &[&str] = &[
    "area_needs",
    "txt_needs_count",
    "txt_needs_first",
    "txt_needs_second",
    "btn_needs",
];

/// The controls of the N-th reward (NQP-044), under its group.
pub const VIEWER_REWARD_CONTROLS: &[&str] = &[
    "area_return",
    "txt_return_first",
    "txt_return_second",
    "btn_return",
];

impl ViewerSections {
    /// NQP-001, NQP-044A: the headings, the groups and every entry's controls in them (`<group>/<control>_<N>`),
    /// each required; an empty heading is none.
    pub fn controls(&self) -> impl Iterator<Item = (String, Requirement)> + '_ {
        [
            (&self.needs, VIEWER_NEED_CONTROLS),
            (&self.rewards, VIEWER_REWARD_CONTROLS),
        ]
        .into_iter()
        .flat_map(|(section, controls)| {
            std::iter::once(section.heading.clone())
                .filter(|heading| !heading.is_empty())
                .chain(section.groups.iter().cloned())
                .chain((0..section.capacity()).flat_map(move |index| {
                    let group = section.group(index).unwrap_or_default();
                    controls
                        .iter()
                        .map(move |control| format!("{group}/{control}_{index}"))
                }))
        })
        .map(|path| (path, Requirement::Required))
    }
}

/// NQP-044A (Q-2409): `nqp.viewer.sections`, when set.
pub fn viewer_sections(profile: &Profile) -> Option<ViewerSections> {
    read(profile, "nqp.viewer.sections")
}

pub fn row_count(profile: &Profile) -> u8 {
    profile.int("nqp.board.rows").unwrap_or(12).clamp(1, 32) as u8
}
fn spec(window: &str) -> Option<&'static WindowSpec> {
    if window.starts_with(STRIP_PREFIX) && window != STRIP_PREFIX {
        return Some(&STRIP_STYLE);
    }
    WINDOWS
        .iter()
        .flat_map(|group| group.iter())
        .find(|spec| spec.name == window)
}

pub fn is_story(name: &str) -> bool {
    STORY_WINDOWS.iter().any(|spec| spec.name == name)
}

/// The controls `nqp.windows.npc_dialogue_menu.rows` (`pitch_from` only when `pitch` is 0) or
/// `nqp.windows.npc_dialogue.pager` names, "" entries left out (NQP-001, Q-2072).
fn replacement_controls(value: &ProfileValue) -> impl Iterator<Item = &str> {
    let pitch_from = !matches!(field(value, "pitch"), Some(ProfileValue::Int(pitch)) if *pitch > 0);
    let one = |key| field(value, key).and_then(profile_str);
    let list = |key| profile_paths(value, key);
    one("button")
        .into_iter()
        .chain(one("label"))
        .chain(one("pitch_from").filter(|_| pitch_from))
        .chain(one("previous"))
        .chain(one("next"))
        .chain(
            [
                "templates",
                "grow",
                "follow",
                "single",
                "first",
                "middle",
                "last",
                "enter",
            ]
            .into_iter()
            .flat_map(list),
        )
        .filter(|path| !path.is_empty())
}

pub fn expand<T: Tree>(
    tree: &T,
    profile: &Profile,
    name: &str,
    nation: u32,
    map_pages: Option<&Table>,
) -> Expanded<T::Id> {
    use Requirement::{Optional, Required, Run};
    let mut result = Expanded::default();
    let (Some(spec), Some(root)) = (spec(name), tree.root()) else {
        return result;
    };
    let binding = control_binding(profile, name);
    let resolve = |path: &str| spec.control(tree, root, path, binding, profile, nation);
    let remap = |path: &str| spec.remap(binding, profile, path, nation);
    let page_views = profile.list("nqp.helper.page_view").unwrap_or_default();
    let faq_view = profile.get("nqp.helper.faq_view");
    // NQP-001 and HLP-016: a list with its own page view does not use the fallback text.
    let has_page_view = |source| {
        page_views
            .iter()
            .any(|row| field(row, "from").and_then(profile_str).unwrap_or("help") == source)
    };
    // HUD-007 rule 3: controls a rule uses only under a profile setting, with that setting.
    let mut gated = Vec::new();
    // HUD-008 and HLP-001: a control found with another kind is unresolved, and reported as of the wrong kind. A
    // `strict` lookup checks the kind whatever the window.
    let matches_kind = |id: T::Id, kind: Kind| tree.node(id).is_some_and(|node| kind.matches(node.kind));
    let mut bind = |path: &str, requirement, kind: Kind, found: Option<T::Id>, strict: bool| {
        let node = found.filter(|&id| !(strict || spec.checks_kind()) || matches_kind(id, kind));
        result.push_found(path, kind, requirement, found.is_some(), node);
    };
    // HLP-073A (Q-2411): when every note kind's button lies inside the editor, the kind popup and its toggle are not
    // needed and may be missing.
    let kinds_in_editor = name == "world_map" && world_map_note_kinds_in_editor(profile);
    // UIS-035A (Q-2408): a list bound to rows of controls needs those controls instead of its list node.
    let row_lists: Vec<_> = crate::engine::hud::ROW_LISTS
        .iter()
        .filter(|(window, _)| *window == name)
        .flat_map(|(_, lists)| lists.iter())
        .filter_map(|list| Some((*list, crate::engine::hud::list_rows(profile, name, list)?)))
        .collect();
    for &path in spec.controls {
        if row_lists.iter().any(|(list, _)| *list == path) {
            continue;
        }
        if name == "helper" && path == "txt_help" {
            if has_page_view("help")
                && (!matches!(faq_view, Some(ProfileValue::Record(_))) || has_page_view("faq"))
            {
                continue;
            }
            gated.push((path, HELP_TEXT_SETTING));
        }
        // HLP-001 and HLP-020: the helper menu is used when the subbar is configured.
        let requirement = if name == "story_bottom" && path == "txt_skip" {
            Optional { rule: "BLC-042" }
        } else if name == "warp_list" && matches!(path, "img_picture" | "txt_levels") {
            // NQP-032A (Q-2488): a destination's picture and levels show where the layout has them.
            Optional { rule: "NQP-032A" }
        } else if name == "helper" && GUIDE_SEARCH.contains(&path) {
            Optional { rule: "NQP-048" }
        } else if name == "quest_tracker" && TRACKER_OPTIONAL.contains(&path) {
            Optional { rule: "NQP-049A" }
        } else if name == "task_bar" && !profile.front_data().windows.contains_key("task_bar_sub") {
            Optional { rule: "HLP-020" }
        } else if kinds_in_editor && matches!(path, "grp_note_edit/btn_kind" | "grp_kind") {
            Optional { rule: "HLP-073A" }
        } else if let Some(style) = name.strip_prefix(STRIP_PREFIX)
            && matches!(path, "btn_fold" | "btn_unfold")
            && !["wkc.strip.fold_carriers", "wkc.strip.foldable"]
                .iter()
                .any(|key| {
                    profile
                        .list(key)
                        .unwrap_or_default()
                        .iter()
                        .any(|value| profile_str(value) == Some(style))
                })
        {
            continue;
        } else {
            if name.starts_with(STRIP_PREFIX) && matches!(path, "btn_fold" | "btn_unfold") {
                gated.push((path, STRIP_FOLD_SETTING));
            }
            Required
        };
        bind(
            path,
            requirement,
            canonical_kind(name, path),
            resolve(path),
            false,
        );
    }
    // NQP-001 (Q-2072): template rows (NQP-028) and the pager (NQP-029) replace the windows' choice runs, and the
    // controls they name are required instead.
    let replaced_by = |key| {
        binding
            .and_then(|value| field(value, key))
            .filter(|value| **value != ProfileValue::Unset)
    };
    let replacement = match name {
        "npc_dialogue_menu" => replaced_by("rows"),
        "npc_dialogue" => replaced_by("pager"),
        _ => None,
    };
    for (_, rows) in &row_lists {
        for (path, kind) in super::hud::row_list_controls(rows) {
            bind(path, Required, kind, resolve(path), true);
        }
    }
    // NQP-044A (Q-2409): the viewer's sections replace its shared `group_N` rows, and their controls are required.
    let sections = (name == "quest_viewer")
        .then(|| viewer_sections(profile))
        .flatten();
    for &(first, last, patterns) in spec.runs {
        if replacement.is_some() {
            break;
        }
        if sections.is_some() && patterns.first() == Some(&VIEWER_GROUP) {
            continue;
        }
        let Some((anchor, others)) = patterns.split_first() else {
            continue;
        };
        // NQP-001 and NQP-048: indexed descendants end at the first missing row.
        // HLP-033 and HLP-067: help and finder rows follow their authored slots, even across a gap.
        let requirement = match name {
            "help" => Optional { rule: "HLP-033" },
            "world_map" => Optional { rule: "HLP-067" },
            _ => Run,
        };
        let mut ended = false;
        for index in first..=last {
            let path = indexed_id(anchor, index);
            let marked = super::binding_mark(&path, requirement, &remap);
            if ended && marked != Some(Required) {
                continue;
            }
            let kind = canonical_kind(name, &path);
            let found = resolve(&path);
            let node = found.filter(|&id| matches_kind(id, kind));
            if node.is_none() && requirement == Run {
                if index == first || marked == Some(Required) {
                    bind(&path, Run, kind, found, true);
                }
                ended = true;
                continue;
            }
            bind(&path, requirement, kind, found, true);
            if node.is_none() {
                continue;
            }
            for pattern in others {
                let path = indexed_id(pattern, index);
                bind(
                    &path,
                    Required,
                    canonical_kind(name, &path),
                    resolve(&path),
                    false,
                );
            }
        }
    }
    if let Some(sections) = &sections {
        for (path, requirement) in sections.controls() {
            let kind = canonical_kind(name, &path);
            bind(&path, requirement, kind, resolve(&path), false);
        }
    }
    if let Some(replacement) = replacement {
        // NQP-028 (Q-2143): the rows' click target is a button or a text control, `label`'s own included, whatever
        // its ID; a control of another kind is reported as of the wrong kind. `button` is named first.
        let button = field(replacement, "button").and_then(profile_str);
        let mut named: Vec<&str> = Vec::new();
        for path in replacement_controls(replacement) {
            if !named.contains(&path) {
                named.push(path);
                if Some(path) == button {
                    bind(path, Required, Kind::TextOrButton, resolve(path), true);
                } else {
                    bind(path, Required, canonical_kind(name, path), resolve(path), false);
                }
            }
        }
    }
    if name == "party" {
        // NQP-060 and NQP-062: status layers are required on each authored member row.
        for index in 0..64 {
            let anchor = format!("static_name_{index}");
            if resolve(&anchor).is_none() {
                break;
            }
            let path = format!("txt_level_{index}");
            bind(
                &path,
                Optional { rule: "NQP-060" },
                Kind::Text,
                resolve(&path),
                false,
            );
            for layer in profile.list("nqp.party.layers").unwrap_or_default() {
                if let Some(suffix) = field(layer, "suffix").and_then(profile_str) {
                    let path = format!("progress_hp_{index}_{suffix}");
                    bind(&path, Required, Kind::Progress, resolve(&path), false);
                }
            }
        }
    }
    if name == "party_board" {
        // NQP-071: the profile supplies the row count and column offsets.
        for index in 0..row_count(profile) {
            let path = format!("btn_{index:02}");
            bind(&path, Required, Kind::Button, resolve(&path), false);
            for (_, first) in columns(profile) {
                let path = format!("text_{:02}", first + index);
                bind(&path, Required, Kind::Text, resolve(&path), false);
            }
        }
    }
    if name == "end_screen" {
        // BLC-020: every image named by an end-screen set is bound.
        let paths: BTreeSet<_> = profile
            .list("blc.end_screen.sets")
            .unwrap_or_default()
            .iter()
            .filter_map(|set| {
                if let ProfileValue::Record(fields) = set {
                    Some(fields.keys())
                } else {
                    None
                }
            })
            .flatten()
            .collect();
        for path in paths {
            bind(path, Required, Kind::Image, resolve(path), true);
        }
    }
    match name {
        "task_bar_sub" => {
            // HLP-021 and HLP-023: the profile supplies button and collapse bindings.
            for row in subbar_buttons(profile) {
                bind(&row.control, Required, Kind::Button, resolve(&row.control), false);
            }
            if let Some(collapse) = profile.get("hlp.subbar.collapse") {
                let measure = field(collapse, "measure").and_then(profile_str);
                for path in profile_paths(collapse, "hide")
                    .chain(profile_paths(collapse, "shift"))
                    .chain(measure)
                {
                    bind(
                        path,
                        Optional { rule: "HLP-023" },
                        Kind::Any,
                        resolve(path),
                        false,
                    );
                }
            }
        }
        "world_map" => {
            // HLP-060, HLP-064 and HLP-073: pages, links and note kinds select their own controls.
            for row in map_pages.into_iter().flat_map(Table::rows) {
                for (key, kind) in [("group", Kind::Window), ("area", Kind::Area)] {
                    if let Some(Value::Str(path) | Value::Text(path)) = row.get(key) {
                        bind(path, Required, kind, resolve(path), false);
                    }
                }
            }
            for row in profile.list("hlp.world_map.links").unwrap_or_default() {
                for (key, kind) in [("area", Kind::Area), ("highlight", Kind::Any)] {
                    if let Some(path) = field(row, key).and_then(profile_str) {
                        bind(path, Required, kind, resolve(path), false);
                    }
                }
            }
            for row in profile.list("hlp.world_map.note_kinds").unwrap_or_default() {
                if let Some(path) = field(row, "button").and_then(profile_str) {
                    let path = world_map_note_kind_path(path);
                    bind(&path, Required, Kind::Button, resolve(&path), false);
                }
            }
        }
        "helper" => {
            // NQP-048 and HLP-014 to HLP-017: these selectors are paths from the journal root.
            let mut direct = |path: &str, kind| {
                bind(path, Required, kind, tree.find(path.split('/')), true);
            };
            for tab in &profile.front_data().helper.tabs {
                direct(&tab.button, Kind::Button);
                for group in &tab.groups {
                    direct(group, Kind::Window);
                }
            }
            if let Some(menu) = &profile.front_data().helper.help_menu {
                direct(&menu.template, Kind::Button);
            }
            for row in page_views.iter().chain(faq_view) {
                for (key, kind) in [
                    ("group", Kind::Window),
                    ("results", Kind::Window),
                    ("tree", Kind::Tree),
                    ("line", Kind::Text),
                    ("title", Kind::Text),
                    ("text", Kind::Text),
                    ("picture", Kind::Image),
                    ("find", Kind::Button),
                    ("back", Kind::TextOrButton),
                ] {
                    if let Some(path) = field(row, key).and_then(profile_str) {
                        direct(path, kind);
                    }
                }
                for path in profile_paths(row, "replaces") {
                    direct(path, Kind::Window);
                }
            }
        }
        "party_board" if tree.find(["confirm_box"]).is_some() => {
            // NQP-001 and IWN-001: the authored board confirmation uses its own child controls.
            for (path, kind) in [
                ("confirm_box/text_msg", Kind::Text),
                ("confirm_box/btn_ok", Kind::Button),
                ("confirm_box/btn_cancel", Kind::Button),
            ] {
                bind(path, Required, kind, tree.find(path.split('/')), true);
            }
        }
        _ => {}
    }
    for (path, setting) in gated {
        result.gate(path, setting);
    }
    result.apply_mappings(remap);

    result
}

/// NQP-048 and HLP-016: the helper's fallback help text is bound only while a help list has no page view.
const HELP_TEXT_SETTING: &str = "nqp.helper.page_view does not cover the help lists";

/// WKC-052: a strip's fold buttons are bound only for the styles these settings list.
const STRIP_FOLD_SETTING: &str = "wkc.strip.foldable or wkc.strip.fold_carriers lists the strip's style";

/// HLP-001 and HLP-073: a bare note-kind button ID names a child of the kind popup.
pub fn world_map_note_kind_path(button: &str) -> Cow<'_, str> {
    if button.contains('/') {
        Cow::Borrowed(button)
    } else {
        Cow::Owned(format!("grp_kind/{button}"))
    }
}

/// HLP-073A (Q-2411): whether the profile lists note kinds and every kind's button is a path inside `grp_note_edit`.
/// The editor then chooses kinds itself, so `btn_kind` and `grp_kind` are not needed, and a press on a kind button
/// counts whenever the editor is open.
pub fn world_map_note_kinds_in_editor(profile: &Profile) -> bool {
    let rows = profile.list("hlp.world_map.note_kinds").unwrap_or_default();
    !rows.is_empty()
        && rows.iter().all(|row| {
            field(row, "button")
                .and_then(profile_str)
                .is_some_and(|button| world_map_note_kind_path(button).starts_with("grp_note_edit/"))
        })
}

pub fn subbar_buttons(profile: &Profile) -> Vec<TaskbarButton> {
    read(profile, "hlp.subbar.buttons").unwrap_or_default()
}

fn profile_paths<'a>(row: &'a ProfileValue, key: &str) -> impl Iterator<Item = &'a str> {
    let values = match field(row, key) {
        Some(ProfileValue::List(values)) => values.as_slice(),
        _ => &[],
    };
    values.iter().filter_map(profile_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ui_bindings::LayoutTree;
    use cs_formats::layout::{LayoutNode, NodeKind};
    use std::collections::BTreeMap;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn nation_remap_uses_only_the_selected_nation() {
        let node = |id: &str, children| LayoutNode {
            kind: NodeKind::Window { styles: Vec::new() },
            id: id.into(),
            rect: [0, 0, 10, 10],
            drag: None,
            role: 0,
            tooltip: None,
            sounds: Default::default(),
            resident: Default::default(),
            hidden: false,
            children,
        };
        let layout = node(
            "root",
            vec![
                node("canonical", Vec::new()),
                node("panel", vec![node("portrait", Vec::new())]),
            ],
        );
        let tree = LayoutTree::new(&layout);
        let root = tree.root().unwrap();
        let schema = crate::engine::profile_schema().unwrap();
        let tables = crate::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        let by_nation = ProfileValue::Record(BTreeMap::from([
            ("1".into(), "panel/portrait".into()),
            ("255".into(), "".into()),
        ]));
        let ids = ProfileValue::Record(BTreeMap::from([("canonical".into(), by_nation)]));
        let binding = ProfileValue::Record(BTreeMap::from([("ids".into(), ids)]));
        let spec = WindowSpec::paths("helper", &[], &[]);
        let resolve = |nation| spec.control(&tree, root, "canonical", Some(&binding), &profile, nation);
        assert_eq!(resolve(1), Some(tree.find(["panel", "portrait"]).unwrap()));
        assert_eq!(resolve(2), Some(tree.find(["canonical"]).unwrap()));
        assert_eq!(resolve(255), None);
    }

    #[allow(clippy::unwrap_used)]
    fn dialogue_profile(windows: &str) -> Profile {
        let source = crate::MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name='dialogue'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']",
            )
            .with("profile/ui/quests_party.toml", windows);
        Profile::load(
            &source,
            &crate::engine::profile_schema().unwrap(),
            &crate::engine::engine_tables().unwrap(),
        )
        .unwrap()
    }

    /// The unresolved required bindings of an empty window `name`.
    #[allow(clippy::unwrap_used)]
    fn missing(profile: &Profile, name: &str) -> Vec<String> {
        let empty = layout("");
        let tree = LayoutTree::new(&empty);
        expand(&tree, profile, name, 1, None)
            .unresolved_required()
            .map(|(path, _)| path.to_owned())
            .collect()
    }

    const ROWS: &str = "[nqp.windows.npc_dialogue_menu]\nrows={templates=['img_row','btn_row','txt_row'],\
                        button='btn_row',label='txt_row',pitch_from='img_back',grow=['img_back'],follow=['img_end']}";
    const PAGER: &str = "[nqp.windows.npc_dialogue]\npager={previous='btn_prev',next='btn_next',single=['btn_ok'],\
                         first=['','btn_up'],middle=[],last=['btn_end','btn_up'],enter=['btn_enter']}";

    /// NQP-001 (Q-2072): with `rows` the menu's `group_menu_N`/`btn_N` run is not required and every control `rows`
    /// names is (`pitch_from` only when `pitch` is 0); with `pager` the talk's `group_N`/`btn_normal_N` run is not
    /// required and every control the pager names is. Without them nothing changes.
    #[test]
    fn nqp_001_rows_and_pager_replace_the_choice_runs_and_require_their_controls() {
        let run = |missing: &[String], prefixes: &[&str]| {
            missing
                .iter()
                .any(|path| prefixes.iter().any(|prefix| path.starts_with(prefix)) && path != "btn_close")
        };
        let plain = dialogue_profile("");
        assert!(run(&missing(&plain, "npc_dialogue_menu"), &["group_menu_"]));
        assert!(run(&missing(&plain, "npc_dialogue"), &["group_", "btn_normal_"]));

        let rows = dialogue_profile(ROWS);
        let menu = missing(&rows, "npc_dialogue_menu");
        assert!(!run(&menu, &["group_menu_", "btn_0", "btn_1"]), "{menu:?}");
        for id in [
            "img_row",
            "btn_row",
            "txt_row",
            "img_back",
            "img_end",
            "txt_talk",
            "img_bottom",
        ] {
            assert_eq!(
                menu.iter().filter(|path| *path == id).count(),
                1,
                "{id}: {menu:?}"
            );
        }
        assert!(run(&missing(&rows, "npc_dialogue"), &["group_"]));
        let pitched =
            dialogue_profile(&ROWS.replace("pitch_from='img_back'", "pitch=20,pitch_from='img_pitch'"));
        assert!(!missing(&pitched, "npc_dialogue_menu").contains(&"img_pitch".to_owned()));
        let zero = dialogue_profile(&ROWS.replace("pitch_from='img_back'", "pitch=0,pitch_from='img_pitch'"));
        assert!(missing(&zero, "npc_dialogue_menu").contains(&"img_pitch".to_owned()));

        let pager = dialogue_profile(PAGER);
        let talk = missing(&pager, "npc_dialogue");
        assert!(!run(&talk, &["group_", "btn_normal_"]), "{talk:?}");
        for id in [
            "btn_prev",
            "btn_next",
            "btn_ok",
            "btn_up",
            "btn_end",
            "btn_enter",
            "txt_talk",
        ] {
            assert_eq!(
                talk.iter().filter(|path| *path == id).count(),
                1,
                "{id}: {talk:?}"
            );
        }
        assert!(!talk.iter().any(String::is_empty));
        assert!(run(&missing(&pager, "npc_dialogue_menu"), &["group_menu_"]));
    }

    /// NQP-001 (Q-2072, HUD-002): a binding remapped to "" is not required, also one `rows` names.
    #[test]
    fn nqp_001_a_binding_remapped_to_empty_is_not_required() {
        let plain = dialogue_profile("");
        let talk = missing(&plain, "npc_dialogue");
        for id in ["txt_title", "img_npc", "img_bottom"] {
            assert!(talk.contains(&id.to_owned()), "{id}");
        }
        let remapped = dialogue_profile(
            "[nqp.windows.npc_dialogue.ids]\ntxt_title=''\nimg_npc=''\nimg_bottom=''\n\
             [nqp.windows.npc_dialogue_menu]\nrows={templates=['btn_row'],button='btn_row',label='txt_row',pitch=1}\n\
             ids={img_npc='',btn_row=''}",
        );
        let talk = missing(&remapped, "npc_dialogue");
        for id in ["txt_title", "img_npc", "img_bottom"] {
            assert!(!talk.contains(&id.to_owned()), "{id}");
        }
        assert!(talk.contains(&"txt_talk".to_owned()));
        let menu = missing(&remapped, "npc_dialogue_menu");
        assert!(!menu.contains(&"img_npc".to_owned()));
        assert!(!menu.contains(&"btn_row".to_owned()));
        assert!(menu.contains(&"txt_row".to_owned()));
    }

    /// NQP-028 (Q-2143): `rows.button` may name a text control, `label`'s own included, or a button; a control of
    /// another kind (an image, a static) is reported as of the wrong kind, whatever its ID.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn nqp_028_q2143_a_row_button_may_be_a_text_or_a_button_but_not_an_image() {
        let report = |button: &str, kind: &str| {
            let profile = dialogue_profile(&format!(
                "[nqp.windows.npc_dialogue_menu]\nrows={{templates=['Text_Menu'],button='{button}',\
                 label='Text_Menu',pitch_from='Text_Menu'}}"
            ));
            let font = if kind == "text" {
                "font={role='ui',size=12}\n"
            } else {
                ""
            };
            let layout = layout(&format!(
                "[[root.children]]\nid='Text_Menu'\nkind='text'\nrect=[0,40,100,56]\nfont={{role='ui',size=12}}\n\
                 [[root.children]]\nid='Click_Row'\nkind='{kind}'\nrect=[0,40,100,56]\n{font}"
            ));
            let tree = LayoutTree::new(&layout);
            expand(&tree, &profile, "npc_dialogue_menu", 1, None)
                .unresolved_required()
                .filter(|(path, _)| ["Text_Menu", "Click_Row"].contains(path))
                .map(|(path, wrong)| (path.to_owned(), wrong))
                .collect::<Vec<_>>()
        };
        assert_eq!(report("Text_Menu", "text"), []);
        assert_eq!(report("Click_Row", "text"), []);
        assert_eq!(report("Click_Row", "button"), []);
        assert_eq!(report("Click_Row", "image"), [("Click_Row".to_owned(), true)]);
        assert_eq!(report("Click_Row", "static"), [("Click_Row".to_owned(), true)]);
    }

    #[allow(clippy::unwrap_used)]
    fn layout(children: &str) -> LayoutNode {
        cs_formats::layout::read(
            format!("format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n{children}")
                .as_bytes(),
        )
        .unwrap()
        .root
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn hlp_001_controls_resolve_in_their_named_group_with_their_declared_kind() {
        let schema = crate::engine::profile_schema().unwrap();
        let tables = crate::engine::engine_tables().unwrap();
        let profile = Profile::defaults(&schema, &tables);
        // Both `help` close buttons share an ID; each resolves in its own group. `area_body` is a text.
        let help = layout(
            r#"
[[root.children]]
id='grp_list'
kind='window'
rect=[0,0,50,50]
[[root.children.children]]
id='btn_close'
kind='button'
rect=[0,0,10,10]
[[root.children.children]]
id='btn_row_3'
kind='button'
rect=[0,0,10,10]
[[root.children]]
id='grp_page'
kind='window'
rect=[50,0,100,50]
[[root.children.children]]
id='btn_close'
kind='button'
rect=[50,0,60,10]
[[root.children.children]]
id='area_body'
kind='text'
font={role='ui',size=12}
rect=[50,10,100,50]
[[root.children.children]]
id='txt_title'
kind='image'
rect=[50,0,100,10]
"#,
        );
        let tree = LayoutTree::new(&help);
        let resolve =
            |tree: &LayoutTree<'_>, window, role| resolve_control_for_nation(&profile, tree, window, role, 1);
        assert_eq!(
            resolve(&tree, "help", "grp_list/btn_close"),
            tree.find(["grp_list", "btn_close"])
        );
        assert_eq!(
            resolve(&tree, "help", "grp_page/btn_close"),
            tree.find(["grp_page", "btn_close"])
        );
        assert_ne!(
            resolve(&tree, "help", "grp_list/btn_close"),
            resolve(&tree, "help", "grp_page/btn_close")
        );
        assert_eq!(
            resolve(&tree, "help", "grp_page/area_body"),
            tree.find(["grp_page", "area_body"])
        );
        assert!(resolve(&tree, "help", "grp_list/btn_row_3").is_some());
        // A control of the wrong kind is missing: `txt_*` names a text, not an image.
        assert_eq!(resolve(&tree, "help", "grp_page/txt_title"), None);
        assert_eq!(resolve(&tree, "help", "grp_list/btn_row_4"), None);

        // A world map without `grp_finder` keeps every other control; only the finder rows are missing.
        let map = layout(
            r#"
[[root.children]]
id='btn_close'
kind='button'
rect=[0,0,10,10]
[[root.children]]
id='btn_finder'
kind='button'
rect=[10,0,20,10]
[[root.children]]
id='area_notes'
kind='area'
area_kind='fixture'
rect=[0,10,100,100]
[[root.children]]
id='grp_note_edit'
kind='window'
rect=[0,0,40,40]
[[root.children.children]]
id='edit_note'
kind='entry'
font={role='ui',size=12}
rect=[0,0,40,20]
"#,
        );
        let tree = LayoutTree::new(&map);
        for role in ["btn_close", "btn_finder", "area_notes", "grp_note_edit/edit_note"] {
            assert!(resolve(&tree, "world_map", role).is_some(), "{role}");
        }
        for role in ["grp_finder", "grp_finder/txt_find_0", "grp_finder/scroll"] {
            assert_eq!(resolve(&tree, "world_map", role), None, "{role}");
        }
    }

    /// A profile of the quest window values `quests` and the HUD values `hud`.
    #[allow(clippy::unwrap_used)]
    fn bound_profile(quests: &str, hud: &str) -> Profile {
        let source = crate::MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name='rows'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui','hud']",
            )
            .with("profile/ui/quests_party.toml", quests)
            .with(crate::engine::hud::FILE, hud);
        Profile::load(
            &source,
            &crate::engine::profile_schema().unwrap(),
            &crate::engine::engine_tables().unwrap(),
        )
        .unwrap()
    }

    /// NQP-044A (Q-2409): with `nqp.viewer.sections` the viewer's shared `group_N` run is not required; the headings
    /// (an empty one is none), the groups and every entry's controls in its group are, and the tags stay. UIS-035A
    /// (Q-2408): a warp list and a resurrection list bound to rows need the rows' controls instead of the list node.
    /// Without either nothing changes.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn nqp_044a_q2409_sections_and_uis_035a_q2408_rows_replace_the_controls_they_stand_for() {
        let resurrection = |profile: &Profile| -> Vec<String> {
            let empty = layout("");
            let tree = LayoutTree::new(&empty);
            super::super::hud::expand(&tree, profile, WindowRole::Resurrection)
                .unresolved_required()
                .map(|(path, _)| path.to_owned())
                .collect()
        };
        let shared = |missing: &[String]| {
            missing
                .iter()
                .any(|path| (0..4).any(|index| path.starts_with(&format!("group_{index}"))))
        };
        let plain = bound_profile("", "");
        let viewer = missing(&plain, "quest_viewer");
        assert!(shared(&viewer), "{viewer:?}");
        assert!(missing(&plain, "warp_list").contains(&"list_warps".to_owned()));
        assert!(resurrection(&plain).contains(&"List_item".to_owned()));

        let bound = bound_profile(
            "[nqp.viewer]\nsections={needs={heading='head_needs',groups=['need_0','need_1'],per_group=2},\
             rewards={heading='',groups=['gift_0'],per_group=3}}",
            "windows.warp_list.rows.list_warps={rows=[{label='str_warp0'},{label='str_warp1',button='btn_warp1',\
             group='grp_warp1'}],select='img_select'}\n\
             windows.resurrection.rows.List_item={rows=[{label='group_0/text_msg',button='group_0/btn',group='group_0'}]}",
        );
        let viewer = missing(&bound, "quest_viewer");
        assert!(!shared(&viewer), "{viewer:?}");
        let mut expected = vec![
            "head_needs".to_owned(),
            "need_0".into(),
            "need_1".into(),
            "gift_0".into(),
        ];
        for index in 0..4 {
            for control in VIEWER_NEED_CONTROLS {
                expected.push(format!("need_{}/{control}_{index}", index / 2));
            }
        }
        for index in 0..3 {
            for control in VIEWER_REWARD_CONTROLS {
                expected.push(format!("gift_0/{control}_{index}"));
            }
        }
        for path in &expected {
            assert_eq!(
                viewer.iter().filter(|found| *found == path).count(),
                1,
                "{path}: {viewer:?}"
            );
        }
        assert!(
            !viewer
                .iter()
                .any(|path| path.starts_with("need_") && !expected.contains(path)),
            "{viewer:?}"
        );
        assert!(viewer.contains(&"img_tag_1".to_owned()), "{viewer:?}");
        let warps = missing(&bound, "warp_list");
        assert!(!warps.contains(&"list_warps".to_owned()), "{warps:?}");
        for path in [
            "str_warp0",
            "str_warp1",
            "btn_warp1",
            "grp_warp1",
            "img_select",
            "btn_ok",
        ] {
            assert!(warps.contains(&path.to_owned()), "{path}: {warps:?}");
        }
        let rows = resurrection(&bound);
        assert!(!rows.contains(&"List_item".to_owned()), "{rows:?}");
        for path in ["group_0/text_msg", "group_0/btn", "group_0", "btn_ok"] {
            assert!(rows.contains(&path.to_owned()), "{path}: {rows:?}");
        }
    }

    /// NQP-032A (Q-2488): `warp_list`'s `img_picture` and `txt_levels` are optional: missing, they are reported under
    /// the rule and nothing else is required; present, they bind.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn nqp_032a_q2488_warp_picture_and_levels_are_optional_controls() {
        let profile = bound_profile("", "");
        let empty = layout("");
        let tree = LayoutTree::new(&empty);
        let missing = expand(&tree, &profile, "warp_list", 1, None);
        let optional: Vec<_> = missing.missing_optional().collect();
        for path in ["img_picture", "txt_levels"] {
            assert!(optional.contains(&(path, "NQP-032A")), "{path}: {optional:?}");
            assert!(!missing.missing_required().any(|found| found == path), "{path}");
        }
        assert!(missing.missing_required().any(|found| found == "list_warps"));
        let full = layout(
            "[[root.children]]\nid='img_picture'\nkind='image'\nrect=[0,0,10,10]\n\
             [[root.children]]\nid='txt_levels'\nkind='text'\nrect=[0,10,10,20]\nfont={role='ui',size=12}\n",
        );
        let tree = LayoutTree::new(&full);
        let bound = expand(&tree, &profile, "warp_list", 1, None).controls();
        assert!(
            bound.contains_key("img_picture") && bound.contains_key("txt_levels"),
            "{bound:?}"
        );
    }

    /// NQP-049A (Q-2545): the tracker's fold templates, title button, page controls and background are optional,
    /// `btn_line_title` too: missing, they are reported under the rule and are not required; present, they bind.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn nqp_049a_q2545_tracker_templates_pages_and_background_are_optional_controls() {
        let profile = bound_profile("", "");
        let empty = layout("");
        let tree = LayoutTree::new(&empty);
        let missing = expand(&tree, &profile, "quest_tracker", 1, None);
        let optional: Vec<_> = missing.missing_optional().collect();
        for &path in TRACKER_OPTIONAL {
            assert!(optional.contains(&(path, "NQP-049A")), "{path}: {optional:?}");
            assert!(!missing.missing_required().any(|found| found == path), "{path}");
        }
        assert!(missing.missing_required().any(|found| found == "txt_line"));
        let full = layout(
            "[[root.children]]\nid='btn_line_open'\nkind='button'\nrect=[0,0,10,10]\n\
             [[root.children]]\nid='btn_line_close'\nkind='button'\nrect=[0,0,10,10]\n\
             [[root.children]]\nid='btn_line_quest'\nkind='button'\nrect=[10,0,90,10]\n\
             [[root.children]]\nid='bar_page'\nkind='window'\nrect=[0,50,100,60]\n\
             [[root.children.children]]\nid='btn_page_prev'\nkind='button'\nrect=[0,0,10,10]\n\
             [[root.children.children]]\nid='btn_page_next'\nkind='button'\nrect=[20,0,30,10]\n\
             [[root.children.children]]\nid='text_page'\nkind='text'\nrect=[10,0,20,10]\nfont={role='ui',size=12}\n\
             [[root.children]]\nid='btn_back'\nkind='button'\nrect=[90,0,100,10]\n\
             [[root.children]]\nid='img_back'\nkind='image'\ntexture='ui/back.ktx2'\nrect=[0,0,100,60]\n",
        );
        let tree = LayoutTree::new(&full);
        let bound = expand(&tree, &profile, "quest_tracker", 1, None).controls();
        for path in TRACKER_OPTIONAL.iter().filter(|path| **path != "btn_line_title") {
            assert!(bound.contains_key(*path), "{path}: {bound:?}");
        }
    }
}
