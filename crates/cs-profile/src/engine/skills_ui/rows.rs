//! Structured SKC-100 entries.

use serde::Deserialize;

use crate::{
    Entry, Problem, Profile, ProfileSchema, RegisterError, ValueType as V,
    engine::profile_fields::{array, optional, read, record},
};

use super::{CONTROL, EMPTY, FILE, U16, U32, invalid};

macro_rules! names {
    ($ty:ident { $($variant:ident => $name:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
        pub enum $ty { $(#[serde(rename = $name)] $variant),+ }

        impl $ty {
            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            pub(super) fn value_type() -> V {
                V::enumeration(&[$($name),+])
            }
        }
    };
}

names!(HotkeyPolicy { Keep => "keep", Validate => "validate", Clear => "clear" });
names!(CooldownShape { Fan => "fan", Square => "square" });
// SKC-032 (Q-2022): `name_description` gives every filled skill slot the tooltip `[name] description`.
names!(SlotTooltip { None => "none", NameDescription => "name_description" });
// SKC-044 (Q-2396): what a trigger does while a ground aim waits for its point. `cancel` ends the aiming and nothing
// else; `restart` runs the trigger's checks as if there were no aiming.
names!(AimRetrigger { Cancel => "cancel", Restart => "restart" });
// INP-066 (Q-2580): when the ground-aim point is picked. `frame` picks it again every frame; `cursor` only on a frame
// whose cursor position differs from the frame before.
names!(AimFollow { Frame => "frame", Cursor => "cursor" });
names!(TooltipSource {
    Description => "description", MpCost => "mp_cost", HpCost => "hp_cost",
    MpNeed => "mp_need", HpNeed => "hp_need", Level => "level", Points => "points",
    Weapon => "weapon", Item => "item", RequireItem => "require_item", CastTime => "cast_time",
    Cooldown => "cooldown", Range => "range",
});
names!(Affects {
    SelfOnly => "self", Friends => "friends", FriendsOther => "friends_other", Party => "party",
    Clan => "clan", Npcs => "npcs", Enemies => "enemies", Everyone => "everyone",
    DeadFriends => "dead_friends", Owner => "owner",
});

const SIGHT_AFFECTS: &[Affects] = &[
    Affects::Friends,
    Affects::FriendsOther,
    Affects::Party,
    Affects::Clan,
    Affects::Npcs,
    Affects::Enemies,
    Affects::Everyone,
    Affects::DeadFriends,
    Affects::Owner,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    Dead,
    Busy,
    State,
    Cooldown,
    Zone,
    Form,
    Known,
    Mp,
    Hp,
    Weapon,
    Item,
    Target,
    Range,
    Sight,
    Repeat,
    Rule(String),
}

impl Check {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "dead" => Self::Dead,
            "busy" => Self::Busy,
            "state" => Self::State,
            "cooldown" => Self::Cooldown,
            "zone" => Self::Zone,
            "form" => Self::Form,
            "known" => Self::Known,
            "mp" => Self::Mp,
            "hp" => Self::Hp,
            "weapon" => Self::Weapon,
            "item" => Self::Item,
            "target" => Self::Target,
            "range" => Self::Range,
            "sight" => Self::Sight,
            "repeat" => Self::Repeat,
            "rule" => Self::Rule("main".into()),
            name => {
                let stage = name.strip_prefix("rule.")?;
                if stage.is_empty()
                    || !stage
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    return None;
                }
                Self::Rule(stage.to_owned())
            }
        })
    }
}

const CHECK_ORDER: &[&str] = &[
    "dead", "busy", "state", "cooldown", "zone", "form", "known", "mp", "hp", "weapon", "item", "target",
    "range", "sight", "repeat", "rule",
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Show {
    pub classes: Vec<u16>,
    pub controls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TooltipLine {
    pub control: String,
    pub source: TooltipSource,
    pub string: Option<String>,
    pub zero_string: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WeaponText {
    pub kinds: Vec<u16>,
    pub any: bool,
    pub string: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReleaseSound {
    pub weapon_kinds: Vec<u16>,
    pub sound: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ClassChangeEffect {
    pub nation: u8,
    pub effect: u32,
}

/// SKC-044 (Q-2395): a row of `aim.marker_effects`, the ground aiming marker of the players of `nation`, drawn at the
/// effect's own size.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AimMarkerEffect {
    pub nation: u8,
    pub effect: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rows {
    pub show: Vec<Show>,
    pub tooltip_lines: Vec<TooltipLine>,
    pub weapon_texts: Vec<WeaponText>,
    pub check_order: Vec<Check>,
    pub sight_affects: Vec<Affects>,
    pub release_sounds: Vec<ReleaseSound>,
    pub class_change_effects: Vec<ClassChangeEffect>,
    pub hotkey_layouts: Vec<super::HotkeyLayout>,
}

impl Rows {
    pub fn from_profile(profile: &Profile) -> Self {
        let order: Vec<String> = read(profile, "skills.check_order")
            .unwrap_or_else(|| CHECK_ORDER.iter().map(|&name| name.to_owned()).collect());
        Self {
            show: read(profile, "skills.window.show").unwrap_or_default(),
            tooltip_lines: read(profile, "skills.tooltip.lines").unwrap_or_default(),
            weapon_texts: read(profile, "skills.tooltip.weapon_texts").unwrap_or_default(),
            check_order: order.iter().filter_map(|name| Check::parse(name)).collect(),
            sight_affects: read(profile, "skills.sight_affects").unwrap_or_else(|| SIGHT_AFFECTS.to_vec()),
            release_sounds: read(profile, "skills.release_sounds").unwrap_or_default(),
            class_change_effects: read(profile, "skills.class_change_effects").unwrap_or_default(),
            hotkey_layouts: read(profile, "hotkeys.window.layouts").unwrap_or_default(),
        }
    }
}

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    use crate::value::MAX_LIST_ITEMS as MAX;
    for (key, ty, default, description) in [
        (
            "skills.window.show",
            array(
                record(
                    &[("classes", array(U16, 256)), ("controls", array(CONTROL, 4096))],
                    &[],
                ),
                64,
            ),
            EMPTY,
            "Controls shown for the named classes.",
        ),
        (
            "skills.tooltip.lines",
            array(
                record(
                    &[("control", CONTROL), ("source", TooltipSource::value_type())],
                    &[
                        ("string", optional(V::StringId)),
                        ("zero_string", optional(V::StringId)),
                    ],
                ),
                8,
            ),
            EMPTY,
            "Default skill tooltip lines, applied in order.",
        ),
        (
            "skills.tooltip.weapon_texts",
            array(
                record(
                    &[
                        ("kinds", array(U16, 256)),
                        ("any", V::Bool),
                        ("string", V::StringId),
                    ],
                    &[],
                ),
                32,
            ),
            EMPTY,
            "Tooltip strings for weapon kinds.",
        ),
        (
            "skills.check_order",
            array(V::string(64), 64),
            CHECK_ORDER.to_vec().into(),
            "Ordered client checks, including named rule stages.",
        ),
        (
            "skills.repeat_statuses",
            array(super::super::profile_fields::symbol(32), 64),
            EMPTY,
            "Statuses checked for a repeated self-cast. Empty checks every status.",
        ),
        (
            "skills.sight_affects",
            array(Affects::value_type(), MAX),
            SIGHT_AFFECTS
                .iter()
                .map(|affects| affects.name())
                .collect::<Vec<_>>()
                .into(),
            "Skill affects values that require a sight check.",
        ),
        (
            "skills.release_sounds",
            array(
                record(&[("weapon_kinds", array(U16, 256)), ("sound", U32)], &[]),
                16,
            ),
            EMPTY,
            "Release sounds by weapon kind.",
        ),
        (
            "skills.class_change_effects",
            array(record(&[("nation", V::int(0, 255)), ("effect", U32)], &[]), 8),
            EMPTY,
            "Effects played on a class change by nation.",
        ),
    ] {
        schema.register(Entry::binding(key, ty, default, description))?;
    }
    Ok(())
}

pub(super) fn validate(profile: &Profile, problems: &mut Vec<Problem>) {
    let Some(order) = read::<Vec<String>>(profile, "skills.check_order") else {
        return;
    };
    for (index, name) in order.iter().enumerate() {
        if Check::parse(name).is_none() {
            invalid(
                problems,
                FILE,
                &format!("skills.check_order[{index}]"),
                format!("unknown check or invalid rule stage: {name:?}"),
            );
        }
    }
}
