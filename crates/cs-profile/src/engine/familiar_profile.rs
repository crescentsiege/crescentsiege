//! FAM-130 client companion profile declarations.

mod strings;

pub use strings::{FAMILIAR_STRINGS, FamiliarString};

use std::collections::BTreeSet;

use crate::{
    Entry, Origin, Problem, ProblemKind, Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError,
    ValueType as V,
};

use super::{
    hud::TextEffect,
    profile_fields::{array, map, optional, read, record},
};

pub const FILE: &str = "profile/ui/companions.toml";
pub(crate) const GROUP: &str = "companions_ui";
pub(crate) const FILES: &[(&str, &str)] = &[(GROUP, FILE)];

const EMPTY: ProfileValue = ProfileValue::List(Vec::new());
const CONTROL: V = V::String { max_len: 255 };
const FORMAT: V = V::String { max_len: 2048 };
const NONNEGATIVE: V = V::Float {
    min: 0.0,
    max: f32::MAX as f64,
};
const STANCES: &[&str] = &[
    "assist",
    "protect",
    "loot",
    "hide",
    "guard",
    "hold",
    "watch",
    "formation",
    "rest",
];
const CODES: &[&str] = &[
    "ok",
    "none",
    "limit",
    "too_far",
    "not_allowed",
    "stance",
    "no_supply",
    "dead",
    "busy",
    "hungry",
    "no_target",
    "other",
];
const GONE_REASONS: &[&str] = &[
    "dismissed",
    "died",
    "expired",
    "unequipped",
    "owner_died",
    "zone",
    "replaced",
    "logout",
    "gm",
    "other",
];
const STANCE_REASONS: &[&str] = &["rule", "supply", "owner"];
const SIDES: &[&str] = &["above", "below", "left", "right"];
const ROLES: &[&str] = &["familiar", "guard"];
const EVENTS: &[&str] = &[
    "familiar_summoned",
    "familiar_replaced",
    "familiar_hp_low",
    "familiar_fed",
    "familiar_idle",
    "familiar_unused",
];
const WINDOWS: &[&str] = &[
    "familiar",
    "familiar_state",
    "familiar_items",
    "familiar_skills",
    "familiar_bar",
    "familiar_vitals",
    "familiar_balloon",
    "familiar_service",
    "companion_commands",
];
const BAR_ACTIONS: &[&str] = &[
    "stance_next",
    "attack",
    "slot:0",
    "slot:1",
    "slot:2",
    "slot:3",
    "slot:4",
    "slot:5",
    "slot:6",
    "slot:7",
    "slot:8",
    "slot:9",
    "slot:10",
    "slot:11",
    "slot:12",
    "slot:13",
    "slot:14",
    "slot:15",
];

fn fields<const N: usize>(values: [(&str, ProfileValue); N]) -> ProfileValue {
    ProfileValue::Record(
        values
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn name_list(names: &[&str]) -> V {
    array(V::enumeration(names), names.len() as u32)
}

/// FAM-024, FAM-130 (Q-976): a string ID, or a record whose `colour` (u32 ARGB) overrides the default colour.
fn coloured_text() -> V {
    V::OneOf(vec![
        V::StringId,
        record(
            &[],
            &[("text", V::StringId), ("colour", V::int(0, u32::MAX.into()))],
        ),
    ])
}

fn string_map(names: &[&str]) -> V {
    map(V::enumeration(names), V::StringId, names.len() as u32)
}

fn default_ids(prefix: &str, names: &[&str]) -> ProfileValue {
    ProfileValue::Record(
        names
            .iter()
            .map(|&name| (name.to_owned(), format!("{prefix}.{name}").into()))
            .collect(),
    )
}

/// Registers client companion profile entries (FAM-130).
#[derive(Debug, serde::Deserialize)]
pub struct StateTextEffect {
    pub controls: Vec<String>,
    pub effect: TextEffect,
}

pub fn state_text_effects(profile: &Profile) -> Vec<StateTextEffect> {
    read(profile, "fam.state.text_effects").unwrap_or_default()
}

/// FAM-032A (Q-2416): the familiar pages that may show the familiar's model.
pub const MODEL_PAGES: &[&str] = &["familiar_state", "familiar_items"];

/// FAM-032A (Q-2416): the area of `window` (`familiar_state` or `familiar_items`) in which the own familiar's model
/// stands, from `fam.model_area`; none by default.
pub fn model_area<'a>(profile: &'a Profile, window: &str) -> Option<&'a str> {
    match field(profile.get("fam.model_area")?, window)? {
        ProfileValue::Str(area) if !area.is_empty() => Some(area),
        _ => None,
    }
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let windows = record(
        &[],
        &[
            ("ids", map(CONTROL, CONTROL, 4096)),
            ("search", array(CONTROL, 4096)),
        ],
    );
    let anchor = record(&[], &[("window", CONTROL), ("control", CONTROL)]);
    let command = V::OneOf(vec![
        record(
            &[
                ("label", V::StringId),
                ("command", V::enumeration(&["stance"])),
                ("stance", V::enumeration(STANCES)),
            ],
            &[],
        ),
        record(
            &[
                ("label", V::StringId),
                ("command", V::enumeration(&["attack", "stop", "dismiss"])),
            ],
            &[],
        ),
    ]);
    let mut stance_names = STANCES.to_vec();
    stance_names.push("unknown");
    let tooltip_rows = ["name", "level", "progress", "satiety"]
        .map(|name| fields([("text", format!("fam.tooltip.{name}").into())]));

    for entry in [
        Entry::binding(
            "fam.windows",
            map(V::enumeration(WINDOWS), windows, WINDOWS.len() as u32),
            fields([]),
            "Control remaps and search paths by companion window.",
        ),
        Entry::binding(
            "fam.window.page_offset",
            V::list(V::int(i32::MIN.into(), i32::MAX.into()), 2, 2),
            vec![0, 0],
            "Page offset from the familiar frame in pixels.",
        ),
        Entry::binding(
            "fam.vitals.anchor",
            anchor,
            fields([("window", "hp_bar".into())]),
            "Window and optional control for the companion vitals anchor.",
        ),
        Entry::binding(
            "fam.tooltip.rows",
            array(super::items_ui::rows::tooltip_line(), 256),
            tooltip_rows.to_vec(),
            "Rows for the hovered familiar item's record.",
        ),
        Entry::binding(
            "fam.entity.owner_line",
            optional(V::StringId),
            ProfileValue::Unset,
            "Second entity name line with the owner's name.",
        ),
        Entry::binding(
            "fam.gone_lines",
            string_map(GONE_REASONS),
            fields([]),
            "Notices by companion removal reason.",
        ),
        Entry::binding(
            "fam.stance_lines",
            map(V::enumeration(STANCES), coloured_text(), STANCES.len() as u32),
            default_ids("fam.stance_lines", STANCES),
            "Notices by companion stance.",
        ),
        Entry::binding(
            "fam.stance_names",
            string_map(&stance_names),
            default_ids("fam.stance_names", &stance_names),
            "Display names by companion stance.",
        ),
        Entry::binding(
            "fam.codes",
            string_map(CODES),
            default_ids("fam.codes", CODES),
            "Fallback messages by companion result code.",
        ),
        Entry::binding(
            "fam.box_codes",
            array(V::enumeration(CODES), crate::MAX_LIST_ITEMS),
            EMPTY,
            "Companion results displayed in message boxes.",
        ),
        Entry::binding(
            "fam.state.text_effects",
            array(
                record(
                    &[
                        ("controls", array(CONTROL, 32)),
                        ("effect", TextEffect::value_type()),
                    ],
                    &[],
                ),
                8,
            ),
            EMPTY,
            "Text effects for named controls on the familiar state page, in priority order.",
        ),
        Entry::binding(
            "fam.model_area",
            map(V::enumeration(MODEL_PAGES), CONTROL, MODEL_PAGES.len() as u32),
            fields([]),
            "Area of the familiar state or items page in which the own familiar's model stands (FAM-032A).",
        ),
        Entry::constant(
            super::items_ui::FAMILIAR_PREVIEW,
            super::items_ui::familiar_preview_type(),
            ProfileValue::Unset,
            "Orthographic framing and point light for the familiar pages' model, in place of iwn.preview (FAM-032A).",
        ),
        Entry::binding(
            "fam.bar.count_effect",
            TextEffect::value_type(),
            "none",
            "Text effect for familiar bar item counts.",
        ),
        Entry::binding(
            "fam.bar.keys",
            array(V::string(11), 16),
            BAR_ACTIONS
                .iter()
                .take(10)
                .copied()
                .map(ProfileValue::from)
                .collect::<Vec<_>>(),
            "Familiar bar action by key index.",
        ),
        Entry::binding(
            "fam.bar.stance_cycle",
            name_list(STANCES),
            EMPTY,
            "Stance cycle, or the companion kind's order when empty.",
        ),
        Entry::binding(
            "fam.bar.start_dock",
            optional(V::enumeration(SIDES)),
            ProfileValue::Unset,
            "Side of the hotkey bar the familiar bar starts docked at without a saved position, or undocked.",
        ),
        Entry::binding(
            "fam.bar.layout_sides",
            array(name_list(SIDES), 2),
            EMPTY,
            "Hotkey bar sides each familiar bar layout docks to; a layout without a list docks to every side.",
        ),
        Entry::switch(
            "fam.bar.turn_with_hotkeys",
            V::Bool,
            false,
            "Turn a docked familiar bar's layout and side when the hotkey bar changes its layout.",
        ),
        Entry::binding(
            "fam.quiet_reasons",
            name_list(STANCE_REASONS),
            vec![ProfileValue::from("rule")],
            "Stance-change reasons without a notice.",
        ),
        Entry::binding(
            "fam.commands.roles",
            name_list(ROLES),
            vec![ProfileValue::from("guard")],
            "Companion roles that can open the command window.",
        ),
        Entry::binding(
            "fam.commands.list",
            optional(array(command, 16)),
            ProfileValue::Unset,
            "Command rows, generated from the companion stances when omitted.",
        ),
        Entry::binding(
            "fam.helper.events",
            name_list(EVENTS),
            EVENTS.iter().copied().map(ProfileValue::from).collect::<Vec<_>>(),
            "Helper events associated with familiar speech.",
        ),
        Entry::binding(
            "fam.skills.aim_at_target",
            array(V::int(0, u32::MAX.into()), 65_536),
            EMPTY,
            "Familiar skills whose ground aim uses the selection.",
        ),
        Entry::binding(
            "fam.skills.locked_icon",
            optional(V::asset_id()),
            ProfileValue::Unset,
            "Icon for a skill above the familiar's level.",
        ),
        Entry::switch(
            "fam.commands.only_without_familiar",
            V::Bool,
            false,
            "Open commands only without a summoned familiar.",
        ),
        Entry::switch(
            "fam.commands.show_values",
            V::Bool,
            true,
            "Show companion values in the command window.",
        ),
        Entry::binding(
            "fam.percent_format",
            FORMAT,
            "{value:.2}",
            "Number format for familiar percentages.",
        ),
        Entry::binding(
            "fam.vitals.value",
            FORMAT,
            "{cur}/{max}",
            "Number format for current and maximum vitals.",
        ),
    ] {
        schema.register(entry)?;
    }

    for (key, description) in [
        (
            "fam.tooltip.progress_format",
            "Tooltip progress format, inheriting fam.percent_format when omitted.",
        ),
        (
            "fam.tooltip.satiety_format",
            "Tooltip satiety format, inheriting fam.percent_format when omitted.",
        ),
        (
            "fam.vitals.satiety",
            "Vitals satiety format, inheriting fam.percent_format when omitted.",
        ),
    ] {
        schema.register(Entry::binding(
            key,
            optional(FORMAT),
            ProfileValue::Unset,
            description,
        ))?;
    }
    for (key, description) in [
        (
            "fam.window.blocked_by",
            "Windows that block opening the familiar frame.",
        ),
        (
            "fam.window.close_only_by",
            "Windows that allow only closing the familiar frame.",
        ),
        (
            "fam.window.closes",
            "Windows closed when the familiar frame opens.",
        ),
    ] {
        schema.register(Entry::binding(key, array(CONTROL, 256), EMPTY, description))?;
    }
    for (key, max, default, description) in [
        (
            "fam.bar.snap",
            65_535,
            10,
            "Familiar bar docking distance in pixels.",
        ),
        (
            "fam.bar.flash",
            255,
            20,
            "Automatic cast mark flash duration in frames.",
        ),
        (
            "fam.vitals.status_size",
            65_535,
            16,
            "Vitals status icon size in pixels.",
        ),
        (
            "fam.hp_low",
            100,
            30,
            "Health percent threshold for the low health event.",
        ),
        (
            "fam.balloon.offset",
            65_535,
            65,
            "Speech balloon offset in pixels.",
        ),
        (
            "fam.lines.colour",
            u32::MAX.into(),
            0xffffff00_i64,
            "Default familiar notice colour.",
        ),
        (
            "fam.lines.lost_colour",
            u32::MAX.into(),
            0xffff3b3b_i64,
            "Colour for vital losses.",
        ),
        (
            "fam.lines.gained_colour",
            u32::MAX.into(),
            0xff6565ff_i64,
            "Colour for vital gains.",
        ),
        (
            "fam.stance_colour",
            u32::MAX.into(),
            0xffff00ff_i64,
            "Colour for stance notices.",
        ),
    ] {
        schema.register(Entry::constant(key, V::int(0, max), default, description))?;
    }
    for (key, default, description) in [
        ("fam.vitals.delay", 0.3, "Delay before updating the vitals bars."),
        ("fam.vitals.rate", 100.0, "Rate of change of the vitals bars."),
        (
            "fam.idle_time",
            300.0,
            "Seconds without movement before a familiar idle event.",
        ),
        (
            "fam.speech.timeout",
            60.0,
            "Maximum seconds a speech helper event lasts.",
        ),
        ("fam.balloon.time", 7.0, "Speech balloon lifetime in seconds."),
        (
            "fam.balloon.fade",
            1.0,
            "Duration of each speech balloon fade in seconds.",
        ),
    ] {
        schema.register(Entry::constant(key, NONNEGATIVE, default, description))?;
    }
    schema.register(Entry::constant(
        "fam.bar.slots",
        V::int(1, 16),
        8,
        "Number of familiar bar slots.",
    ))?;
    schema.register(Entry::constant(
        "fam.bar.start_layout",
        V::int(0, 1),
        0,
        "Familiar bar layout without a saved one.",
    ))?;
    schema.register(Entry::constant(
        "fam.skills.per_page",
        V::int(1, 32),
        10,
        "Number of familiar skills per page.",
    ))?;
    schema.register(Entry::constant(
        "fam.bar.auto_interval",
        V::float(0.05, 5.0),
        0.1,
        "Minimum seconds between automatic casts.",
    ))?;
    for key in ["fam.texts.none", "fam.texts.not_familiar_skill"] {
        schema.register(Entry::binding(
            key,
            coloured_text(),
            key,
            "String ID or { text, colour } record overriding the familiar window's built-in text (Q-976).",
        ))?;
    }
    for key in ["fam.skills.auto", "fam.skills.no_auto", "fam.commands.mode"] {
        schema.register(Entry::binding(
            key,
            V::StringId,
            key,
            "String ID overriding the familiar window's built-in text.",
        ))?;
    }
    let line = V::OneOf(vec![
        V::StringId,
        record(
            &[],
            &[
                ("text", V::StringId),
                ("enabled", V::Bool),
                ("colour", V::int(0, u32::MAX.into())),
            ],
        ),
    ]);
    for key in [
        "fam.lines.hp_lost",
        "fam.lines.hp_gained",
        "fam.lines.mp_spent",
        "fam.lines.mp_gained",
        "fam.lines.hit",
        "fam.lines.healed",
        "fam.lines.experience",
        "fam.lines.experience_lost",
        "fam.lines.fed",
    ] {
        schema.register(Entry::binding(
            key,
            line.clone(),
            key,
            "Familiar notice text and optional enable switch.",
        ))?;
    }
    Ok(())
}

pub(crate) fn validate(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    let mut invalid = |key: &str, detail: String| {
        if matches!(profile.origin(key), Some(Origin::File(_))) {
            problems.push(Problem::key(FILE, key, ProblemKind::Invalid(detail)));
        }
    };
    for key in [
        "fam.bar.stance_cycle",
        "fam.commands.roles",
        "fam.quiet_reasons",
        "fam.helper.events",
    ] {
        if let Some(ProfileValue::List(values)) = profile.get(key) {
            let mut seen = BTreeSet::new();
            if values
                .iter()
                .any(|value| matches!(value, ProfileValue::Str(name) if !seen.insert(name)))
            {
                invalid(key, "list entries must be distinct".into());
            }
        }
    }
    if let Some(ProfileValue::List(layouts)) = profile.get("fam.bar.layout_sides")
        && layouts.iter().any(|sides| {
            let mut seen = BTreeSet::new();
            matches!(sides, ProfileValue::List(sides) if sides.iter().any(
                |side| matches!(side, ProfileValue::Str(name) if !seen.insert(name)),
            ))
        })
    {
        invalid(
            "fam.bar.layout_sides",
            "sides must be distinct in each list".into(),
        );
    }
    if let Some(ProfileValue::List(keys)) = profile.get("fam.bar.keys")
        && keys.iter().any(
            |value| matches!(value, ProfileValue::Str(action) if !BAR_ACTIONS.contains(&action.as_str())),
        )
    {
        invalid(
            "fam.bar.keys",
            "expected stance_next, attack, or slot:0 through slot:15".into(),
        );
    }
    if let Some(ProfileValue::Record(windows)) = profile.get("fam.windows") {
        for (name, window) in windows {
            if let Some(ProfileValue::Record(ids)) = field(window, "ids") {
                let mut canonical = BTreeSet::new();
                for (id, target) in ids {
                    if !control_path(id)
                        || !canonical.insert(id.to_ascii_lowercase())
                        || !matches!(target, ProfileValue::Str(path) if path.is_empty() || control_path(path))
                    {
                        invalid(
                            "fam.windows",
                            format!("{name}: invalid or duplicate remap {id:?}"),
                        );
                    }
                }
            }
            if let Some(ProfileValue::List(paths)) = field(window, "search")
                && paths
                    .iter()
                    .any(|path| !matches!(path, ProfileValue::Str(path) if control_path(path)))
            {
                invalid("fam.windows", format!("{name}: invalid search path"));
            }
        }
    }
    // FAM-032A (Q-2416): each page names one area by its control path.
    if let Some(ProfileValue::Record(pages)) = profile.get("fam.model_area") {
        for (page, area) in pages {
            if !matches!(area, ProfileValue::Str(path) if control_path(path)) {
                invalid(
                    "fam.model_area",
                    format!("{page}: expected an area's control path"),
                );
            }
        }
    }
    if let Some(ProfileValue::List(rows)) = profile.get("fam.tooltip.rows") {
        let parse = super::items_ui::conditions::item_parser(profile.tables());
        for (index, row) in rows.iter().enumerate() {
            if let Some(ProfileValue::Str(condition)) = field(row, "when")
                && let Err(error) = parse(condition)
            {
                invalid("fam.tooltip.rows", format!("row {index}, when: {error}"));
            }
        }
    }
    let mut seen = BTreeSet::new();
    if aim_skills(profile).any(|id| !seen.insert(id)) {
        invalid("fam.skills.aim_at_target", "skill IDs must be distinct".into());
    }
    let target = super::skill_server::SKILLS;
    if source.is_complete()
        && !source.is_excluded(&crate::compiled_table_id(target))
        && aim_skills(profile).next().is_some()
    {
        match profile.tables().open_from(source, target) {
            Ok(table) => {
                if let Err(error) = validate_aim_skills(profile, |id| table.get(id).is_some()) {
                    invalid("fam.skills.aim_at_target", error);
                }
            }
            Err(error) => invalid("fam.skills.aim_at_target", error.to_string()),
        }
    }
    if source.includes_client_assets()
        && let Some(icon) = profile.str("fam.skills.locked_icon")
    {
        super::profile_fields::check_asset(source, FILE, "fam.skills.locked_icon", icon, "texture", problems);
    }
}

fn aim_skills(profile: &Profile) -> impl Iterator<Item = u32> + '_ {
    match profile.get("fam.skills.aim_at_target") {
        Some(ProfileValue::List(ids)) => ids.as_slice(),
        _ => &[],
    }
    .iter()
    .filter_map(|value| match value {
        ProfileValue::Int(id) => u32::try_from(*id).ok(),
        _ => None,
    })
}

/// Checks FAM-052 skill IDs against a loaded SKS-001 table.
///
/// # Errors
/// Returns the first missing skill ID.
pub fn validate_aim_skills(profile: &Profile, mut exists: impl FnMut(u32) -> bool) -> Result<(), String> {
    aim_skills(profile)
        .find(|&id| !exists(id))
        .map_or(Ok(()), |id| Err(format!("missing key {id} in skills")))
}

fn field<'a>(value: &'a ProfileValue, key: &str) -> Option<&'a ProfileValue> {
    match value {
        ProfileValue::Record(fields) => fields.get(key),
        _ => None,
    }
}

fn control_path(path: &str) -> bool {
    !path.is_empty() && path.split('/').count() <= 16 && super::front::valid_control_path(path)
}
