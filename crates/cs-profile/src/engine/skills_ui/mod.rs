//! Skill-window, casting, and hotkey profile data (SKC-100).

pub mod hotkey_bar;
pub mod layouts;
mod rows;
mod strings;

use crate::{
    Entry, Problem, Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError, ValueType as V,
    engine::profile_fields::{array, check_asset, optional, read, record, scalar_settings, symbol},
};

pub use super::items_ui::HotkeyLayout;
pub use layouts::Window;
pub use rows::*;
pub use strings::{CheckMessage, MessageByClass, SkillString};

use super::hud::TextEffect;

pub const FILE: &str = "profile/skills.toml";

const U16: V = V::Int {
    min: 0,
    max: u16::MAX as i64,
};
const U32: V = V::Int {
    min: 0,
    max: u32::MAX as i64,
};
const UNIT: V = V::Float { min: 0.0, max: 1.0 };
const CONTROL: V = V::String { max_len: 255 };
const EMPTY: ProfileValue = ProfileValue::List(Vec::new());

pub(crate) fn contains_key(key: &str) -> bool {
    key.starts_with("skills.")
        || key.starts_with("hotkeys.cooldown.")
        || matches!(
            key,
            "hotkeys.window.ids"
                | "hotkeys.window.search"
                | "hotkeys.window.layout_button"
                | "hotkeys.window.page_up"
                | "hotkeys.window.page_down"
                | "hotkeys.window.start_layout"
                | "hotkeys.window.frame_over_slots"
                | "hotkeys.count_effect"
                | "hotkeys.slot_tooltip"
                | "hotkeys.slot_tooltip_colour"
                | "hotkeys.mouse_frames"
                | "hotkeys.mouse_frame_time"
                | "hotkeys.mouse_alpha"
                | "aim.marker_effect"
                | "aim.marker_effects"
                | "aim.retrigger"
                | "aim.follow"
                | "aim.ordinary_press"
                | "aim.cast_clears_target"
        )
}

scalar_settings!(Settings, register_scalars, {
    wheel_up_previous: bool = true, "skills.window.wheel_up_previous", switch(V::Bool), "Mouse wheel up goes to the previous skill page.";
    pages: u8 = 0, "skills.window.pages", constant(V::int(0, 64)), "Fixed page count, or zero to use the last filled page.";
    rebuild_keeps_page: bool = true, "skills.window.rebuild_keeps_page", switch(V::Bool), "Keep the displayed page and tab when rebuilding.";
    slots: u8 = 6, "skills.window.slots", constant(V::int(1, 32)), "Skill icon slots per page.";
    disabled_colour: u32 = 0xa028_2828_u32, "skills.window.disabled_colour", constant(U32), "Colour of the flat quad blended over disabled skill icons.";
    cooldown_pie: bool = false, "skills.window.cooldown_pie", switch(V::Bool), "Show cooldown covers in the skill window.";
    drag_colour: u32 = 0xff80_80ff_u32, "skills.tooltip.drag_colour", constant(U32), "Drag tooltip colour.";
    colour_error: u32 = 0xffff_3b3b_u32, "skills.messages.colour_error", constant(U32), "Default skill error colour.";
    colour_state: u32 = 0xffff_ff00_u32, "skills.messages.colour_state", constant(U32), "Status start and end message colour.";
    sight_short: f32 = 0.2, "skills.sight_short", constant(V::float(0.0, 5.0)), "Distance in metres left off the end of the sight ray.";
    sight_ground: bool = true, "skills.sight_ground", switch(V::Bool), "A ground cast tests the sight from the player's mid-height to the aim point; false tests only its range (SKC-043).";
    aim_ring_shrink: f32 = 0.0, "skills.aim_ring_shrink", constant(V::float(0.0, 10.0)), "Metres subtracted from the aiming ring radius.";
    predict: bool = true, "skills.predict", switch(V::Bool), "Predict presentation of the own player's main casts.";
    request_timeout: f32 = 2.0, "skills.request_timeout", constant(V::float(0.5, 10.0)), "Seconds to wait for the first answer to a cast request.";
    stretch_min: f32 = 0.1, "skills.stretch_min", constant(V::float(0.0, 5.0)), "Cast time in seconds above which the action can stretch.";
    npc_cast_action: String = String::from("cast_start"), "skills.npc_cast_action", binding(symbol(64)), "Default NPC cast overlay action.";
    npc_release_action: String = String::from("cast_release"), "skills.npc_release_action", binding(symbol(64)), "Default NPC release overlay action.";
    landing_wait: f32 = 1.0, "skills.landing_wait", constant(V::float(0.0, 5.0)), "Longest wait in seconds for the landing action's hit event.";
    buffs_item_icon: bool = true, "skills.buffs.item_icon", switch(V::Bool), "Use the item's skill icon for statuses from item use.";
    start_layout: u8 = 0, "hotkeys.window.start_layout", constant(V::int(0, 3)), "Initial hotkey layout index.";
    frame_over_slots: bool = false, "hotkeys.window.frame_over_slots", switch(V::Bool), "Redraw the active layout group over the slot icons and cooldown pies.";
    slot_tooltip_colour: u32 = 0xff80_80ff_u32, "hotkeys.slot_tooltip_colour", constant(U32), "Colour of a filled hotkey slot's name and description tooltip.";
    mouse_frame_time: f32 = 0.08, "hotkeys.mouse_frame_time", constant(V::float(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX))), "Seconds between mouse slot animation frames.";
    mouse_alpha: f32 = 1.0, "hotkeys.mouse_alpha", constant(UNIT), "Mouse slot marker opacity.";
    cooldown_segments: u8 = 6, "hotkeys.cooldown.segments", constant(V::int(1, 64)), "Triangle count for the cooldown fan.";
    cooldown_per_group: bool = true, "hotkeys.cooldown.per_group", switch(V::Bool), "Show a cast cooldown on all slots sharing its cooldown group.";
    cooldown_clockwise: bool = true, "hotkeys.cooldown.clockwise", switch(V::Bool), "Sweep the cooldown cover clockwise.";
    cooldown_colour: u32 = 0x8cf4_6161_u32, "hotkeys.cooldown.colour", constant(U32), "Cooldown cover colour.";
    flash_frame_time: f32 = 0.0, "hotkeys.cooldown.flash_frame_time", constant(seconds()), "Seconds between flash frames, or zero for one per rendered frame.";
    flash_alpha: f32 = 0.39, "hotkeys.cooldown.flash_alpha", constant(UNIT), "Ready flash opacity.";
    aim_ordinary_press: bool = false, "aim.ordinary_press", switch(V::Bool), "The left press that fixes a ground aim also selects as an ordinary left press does, without the movement (INP-066).";
    aim_cast_clears_target: bool = false, "aim.cast_clears_target", switch(V::Bool), "The start of a ground skill's cast with a cast time clears the target and stops auto-attack (INP-066).";
});

pub fn icon_uv(profile: &Profile) -> [f32; 4] {
    read(profile, "skills.icon_uv").unwrap_or([0.0, 0.0, 1.0, 1.0])
}

/// INP-066 (Q-2580): `aim.follow`, read alone, for the frame's ground aim.
pub fn aim_follow(profile: &Profile) -> AimFollow {
    read(profile, "aim.follow").unwrap_or(AimFollow::Frame)
}

fn seconds() -> V {
    V::float(0.0, f64::from(f32::MAX))
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    register_scalars(schema)?;
    layouts::register(schema)?;
    rows::register(schema)?;
    strings::register(schema)?;
    for (key, ty, default, description) in [
        (
            "skills.icon_uv",
            V::list(UNIT, 4, 4),
            vec![0.0, 0.0, 1.0, 1.0].into(),
            "Texel fractions for skill icons.",
        ),
        (
            "skills.window.blocked_by",
            array(symbol(64), 16),
            EMPTY,
            "Windows that prevent opening the skill window.",
        ),
        (
            "skills.window.closes",
            array(symbol(64), 16),
            EMPTY,
            "Windows hidden when the skill window opens.",
        ),
        (
            "skills.window.blink_pages",
            optional(array(V::int(1, 15), 15)),
            ProfileValue::Unset,
            "Pages whose spend buttons blink, or the class's pages when omitted.",
        ),
        (
            "skills.window.slot_area_kind",
            optional(V::OneOf(vec![U16, V::string(255)])),
            ProfileValue::Unset,
            "Area kind required for skill icon slots.",
        ),
        (
            "skills.window.unknown_icon",
            optional(V::asset_id()),
            ProfileValue::Unset,
            "Texture for unknown skills.",
        ),
        (
            "skills.reset_hotkeys",
            HotkeyPolicy::value_type(),
            "validate".into(),
            "Hotkey policy after a skill reset.",
        ),
        (
            "skills.class_change_hotkeys",
            HotkeyPolicy::value_type(),
            "validate".into(),
            "Hotkey policy after a class change.",
        ),
        (
            "skills.sight_ignore_zones",
            array(U16, 64),
            EMPTY,
            "Zones that skip object sight checks.",
        ),
        (
            "skills.queue_classes",
            array(U16, 64),
            EMPTY,
            "Classes that can queue skills during auto-attack.",
        ),
        (
            "skills.stunned_action",
            optional(symbol(64)),
            ProfileValue::Unset,
            "Stun overlay action.",
        ),
        (
            "hotkeys.window.layout_button",
            optional(CONTROL),
            ProfileValue::Unset,
            "Hotkey layout cycle button ID.",
        ),
        (
            "hotkeys.window.page_up",
            optional(CONTROL),
            ProfileValue::Unset,
            "Previous hotkey page button ID.",
        ),
        (
            "hotkeys.window.page_down",
            optional(CONTROL),
            ProfileValue::Unset,
            "Next hotkey page button ID.",
        ),
        (
            "hotkeys.count_effect",
            TextEffect::value_type(),
            "drop".into(),
            "Effect on hotkey item count text.",
        ),
        (
            "hotkeys.slot_tooltip",
            SlotTooltip::value_type(),
            "none".into(),
            "Tooltip a filled skill hotkey slot carries besides its name text.",
        ),
        (
            "hotkeys.mouse_frames",
            array(V::asset_id(), 32),
            EMPTY,
            "Mouse slot animation textures.",
        ),
        (
            "hotkeys.cooldown.shape",
            CooldownShape::value_type(),
            "fan".into(),
            "Geometry of the cooldown cover.",
        ),
        (
            "hotkeys.cooldown.ready_sound",
            optional(U32),
            ProfileValue::Unset,
            "Sound played when a cooldown finishes.",
        ),
        (
            "hotkeys.cooldown.flash_frames",
            array(V::asset_id(), 32),
            EMPTY,
            "Cooldown ready flash textures.",
        ),
        (
            "aim.marker_effect",
            optional(U32),
            ProfileValue::Unset,
            "Fallback effect for the ground aiming marker.",
        ),
        (
            "aim.marker_effects",
            array(record(&[("nation", V::int(0, 255)), ("effect", U32)], &[]), 16),
            EMPTY,
            "Ground aiming marker by nation, drawn at the effect's own size (SKC-044).",
        ),
    ] {
        schema.register(Entry::binding(key, ty, default, description))?;
    }
    schema.register(Entry::switch(
        "aim.retrigger",
        AimRetrigger::value_type(),
        AimRetrigger::Cancel.name(),
        "What a skill trigger does while a ground aim waits for its point (SKC-044).",
    ))?;
    schema.register(Entry::switch(
        "aim.follow",
        AimFollow::value_type(),
        AimFollow::Frame.name(),
        "When the ground-aim point is picked: every frame, or only when the cursor moves (INP-066).",
    ))?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub blocked_by: Vec<String>,
    pub closes: Vec<String>,
    pub blink_pages: Option<Vec<u8>>,
    pub slot_area_kind: Option<cs_formats::layout::AreaKind>,
    pub unknown_icon: Option<String>,
    pub reset_hotkeys: HotkeyPolicy,
    pub class_change_hotkeys: HotkeyPolicy,
    pub sight_ignore_zones: Vec<u16>,
    pub queue_classes: Vec<u16>,
    pub stunned_action: Option<String>,
    pub layout_button: Option<String>,
    pub page_up: Option<String>,
    pub page_down: Option<String>,
    pub count_effect: TextEffect,
    pub slot_tooltip: SlotTooltip,
    pub mouse_frames: Vec<String>,
    pub cooldown_shape: CooldownShape,
    pub ready_sound: Option<u32>,
    pub flash_frames: Vec<String>,
    pub aim_marker_effect: Option<u32>,
    /// SKC-044 (Q-2395): the marker by nation; the first row of the player's nation wins.
    pub aim_marker_effects: Vec<AimMarkerEffect>,
    /// SKC-044 (Q-2396).
    pub aim_retrigger: AimRetrigger,
    /// INP-066 (Q-2580).
    pub aim_follow: AimFollow,
}

impl Options {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            blocked_by: read(profile, "skills.window.blocked_by").unwrap_or_default(),
            closes: read(profile, "skills.window.closes").unwrap_or_default(),
            blink_pages: read(profile, "skills.window.blink_pages"),
            slot_area_kind: read(profile, "skills.window.slot_area_kind"),
            unknown_icon: read(profile, "skills.window.unknown_icon"),
            reset_hotkeys: read(profile, "skills.reset_hotkeys").unwrap_or(HotkeyPolicy::Validate),
            class_change_hotkeys: read(profile, "skills.class_change_hotkeys")
                .unwrap_or(HotkeyPolicy::Validate),
            sight_ignore_zones: read(profile, "skills.sight_ignore_zones").unwrap_or_default(),
            queue_classes: read(profile, "skills.queue_classes").unwrap_or_default(),
            stunned_action: read(profile, "skills.stunned_action"),
            layout_button: read(profile, "hotkeys.window.layout_button"),
            page_up: read(profile, "hotkeys.window.page_up"),
            page_down: read(profile, "hotkeys.window.page_down"),
            count_effect: read(profile, "hotkeys.count_effect").unwrap_or(TextEffect::Drop),
            slot_tooltip: read(profile, "hotkeys.slot_tooltip").unwrap_or(SlotTooltip::None),
            mouse_frames: read(profile, "hotkeys.mouse_frames").unwrap_or_default(),
            cooldown_shape: read(profile, "hotkeys.cooldown.shape").unwrap_or(CooldownShape::Fan),
            ready_sound: read(profile, "hotkeys.cooldown.ready_sound"),
            flash_frames: read(profile, "hotkeys.cooldown.flash_frames").unwrap_or_default(),
            aim_marker_effect: read(profile, "aim.marker_effect"),
            aim_marker_effects: read(profile, "aim.marker_effects").unwrap_or_default(),
            aim_retrigger: read(profile, "aim.retrigger").unwrap_or(AimRetrigger::Cancel),
            aim_follow: aim_follow(profile),
        }
    }
}

fn invalid(problems: &mut Vec<Problem>, file: &str, key: &str, message: impl Into<String>) {
    problems.push(super::front::key_error(file, key, message.into()));
}

pub(crate) fn validate(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    layouts::validate(profile, problems);
    rows::validate(profile, problems);
    let options = Options::from_profile(profile);
    for (key, id) in [
        ("hotkeys.window.layout_button", options.layout_button),
        ("hotkeys.window.page_up", options.page_up),
        ("hotkeys.window.page_down", options.page_down),
    ] {
        if id.is_some_and(|id| id.trim().is_empty()) {
            invalid(problems, FILE, key, "empty control ID");
        }
    }
    if matches!(options.slot_area_kind, Some(cs_formats::layout::AreaKind::Name(name)) if name.trim().is_empty())
    {
        invalid(problems, FILE, "skills.window.slot_area_kind", "empty area kind");
    }
    if !source.includes_client_assets() {
        return;
    }
    if let Some(id) = options.unknown_icon.as_deref() {
        check_asset(
            source,
            FILE,
            "skills.window.unknown_icon",
            id,
            "texture",
            problems,
        );
    }
    for (key, frames) in [
        ("hotkeys.mouse_frames", &options.mouse_frames),
        ("hotkeys.cooldown.flash_frames", &options.flash_frames),
    ] {
        for (index, id) in frames.iter().enumerate() {
            check_asset(source, FILE, &format!("{key}[{index}]"), id, "texture", problems);
        }
    }
    // Before SKC-090, the server settings alone could supply this file.
    if profile.structured_file(FILE).is_some()
        && profile
            .manifest()
            .is_some_and(|manifest| manifest.profile_api >= crate::ApiVersion { major: 1, minor: 7 })
    {
        strings::validate(profile, source, problems);
    }
}
