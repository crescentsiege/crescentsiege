use std::collections::{BTreeMap, BTreeSet};

use crate::engine::profile_fields::{array, map, numeric_key, read};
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
        "btn_maximize", "area_HPBar", "text_zoneid", "text_position"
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
    Ok(())
}

pub(super) fn validate(profile: &Profile, complete: bool, problems: &mut Vec<Problem>) {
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
