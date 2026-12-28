//! In-world HUD profile values, tables, window roles and localized string IDs (HUD-001 to HUD-199).

mod rows;
pub(super) use rows::{actions as action_type, argument as argument_type};
mod strings;
mod windows;

pub use rows::*;
pub use strings::{HudString, StringDescriptor};
pub(super) use windows::remap_type;
pub use windows::{
    ListRow, ListRows, MAX_BINDINGS, MAX_LIST_ROWS, ROW_LISTS, WindowRole, list_rows, valid_control_path,
};

use cs_formats::table::{ColumnDef, IntType, ScalarType, Schema, Str, Table};

use super::profile_fields::{check_asset, optional, read, scalar_settings};
use crate::{
    DeclareError, EngineTables, Entry, Problem, ProblemKind, Profile, ProfileSchema, ProfileSource,
    ProfileValue, RegisterError, TableOpenError, ValueType as V,
};

pub const FILE: &str = "profile/hud.toml";
pub use super::fonts::CHAT_FILTER;
pub const NPC_SHOUTS: &str = "npc_shouts";

cs_formats::typed_table! {
    pub struct ChatFilter => ChatFilterWord { word: Str = "word" }
}
cs_formats::typed_table! {
    pub struct NpcShouts => NpcShout { npc_type: u32 = "type", text: Str = "text" }
}

const MAX_FLOAT: f64 = f32::MAX as f64;
const POSITIVE: f64 = f32::MIN_POSITIVE as f64;
const U8: i64 = u8::MAX as i64;
const U16: i64 = u16::MAX as i64;
const U32: i64 = u32::MAX as i64;

fn nonnegative() -> V {
    V::float(0.0, MAX_FLOAT)
}

fn positive() -> V {
    V::float(POSITIVE, MAX_FLOAT)
}

fn colour() -> V {
    V::int(0, U32)
}

scalar_settings!(HudSettings, register_scalars, {
    attacked_interval: f32 = 10.0, "hud.alerts.attacked_interval", constant(nonnegative()), "Minimum interval between attacked alerts, in seconds.";
    helper_hp_low: u8 = 30u8, "hud.helper.hp_low", constant(V::int(0, 100)), "Low HP helper threshold, in percent.";
    coords_z_sign: i8 = 1i8, "hud.coords.z_sign", constant(V::OneOf(vec![V::int(-1, -1), V::int(1, 1)])), "Displayed z sign, either -1 or 1.";
    vitals_delay: f32 = 0.0, "hud.vitals.delay", constant(nonnegative()), "Vital bar transition delay, in seconds.";
    vitals_rate: f32 = 100.0, "hud.vitals.rate", constant(positive()), "Vital bar transition rate.";
    vitals_loss_colour: u32 = 0xffff3b3bu32, "hud.vitals.loss_colour", constant(colour()), "Colour of HP and MP loss lines.";
    vitals_gain_colour: u32 = 0xff6565ffu32, "hud.vitals.gain_colour", constant(colour()), "Colour of HP and MP gain lines.";
    vitals_effect_distance: f32 = 3.0, "hud.vitals.effect_distance", constant(nonnegative()), "Vital layer effect distance in front of the camera, in metres.";
    mail_tooltip_colour: u32 = 0xff8080ffu32, "hud.mail.tooltip_colour", constant(colour()), "Unread mail tooltip colour.";
    hp_bar_snap: f32 = 10.0, "hud.hp_bar.snap", constant(nonnegative()), "HP bar snap distance, in pixels.";
    taskbar_start_variant: u8 = 1u8, "hud.taskbar.start_variant", constant(V::int(0, 1)), "Task bar variant to show at entry.";
    taskbar_exp_overlap: f32 = 44.0, "hud.taskbar.exp_overlap", constant(nonnegative()), "Experience bar overlap, in pixels.";
    exp_delay: f32 = 0.3, "hud.exp.delay", constant(nonnegative()), "Experience bar transition delay, in seconds.";
    exp_rate: f32 = 100.0, "hud.exp.rate", constant(positive()), "Experience bar transition rate.";
    exp_colour: u32 = 0xffffff00u32, "hud.exp.colour", constant(colour()), "Experience message colour.";
    buffs_max: u16 = 64u16, "hud.buffs.max", constant(V::int(1, 1024)), "Maximum number of buffs shown.";
    buffs_above_mail: f32 = 5.0, "hud.buffs.above_mail", constant(nonnegative()), "Buff bar offset above the mail icon, in pixels.";
    buffs_minutes_plus_one: bool = false, "hud.buffs.minutes_plus_one", switch(V::Bool), "Add one to whole minutes in buff tooltips.";
    buffs_good_colour: u32 = 0xff8080ffu32, "hud.buffs.good_colour", constant(colour()), "Beneficial buff tooltip colour.";
    buffs_bad_colour: u32 = 0xffff00ffu32, "hud.buffs.bad_colour", constant(colour()), "Harmful buff tooltip colour.";
    buffs_pick_colour: u32 = 0xffff3b3bu32, "hud.buffs.pick_colour", constant(colour()), "Status picking information line colour.";
    buffs_blink_below: f32 = 9.0, "hud.buffs.blink_below", constant(nonnegative()), "Remaining seconds below which buffs blink.";
    buffs_blink_period: f32 = 1.0, "hud.buffs.blink_period", constant(positive()), "Buff blink period, in seconds.";
    buffs_blink_shape: BlinkShape = BlinkShape::Triangle, "hud.buffs.blink_shape", switch(V::enumeration(&["square", "triangle"])), "Buff blink shape: a fade out and back in, or hidden for the first half of each period.";
    target_keep_dead: bool = false, "hud.target.keep_dead", switch(V::Bool), "Keep the selection when the target dies.";
    target_clear_dead: TargetClearDead = TargetClearDead::Death, "hud.target.clear_dead", switch(V::enumeration(&["death", "corpse"])), "When an NPC selection is cleared after its death: at the death or when it becomes a corpse.";
    target_hp_poll: f32 = 2.0, "hud.target.hp_poll", constant(V::OneOf(vec![V::float(0.0, 0.0), V::float(0.5, 60.0)])), "Target HP polling period, in seconds. Zero polls only on selection.";
    target_rate: f32 = 50.0, "hud.target.rate", constant(positive()), "Target HP bar transition rate.";
    target_trail_rate: f32 = 40.0, "hud.target.trail_rate", constant(V::float(POSITIVE, 10_000.0)), "Rate at which a target bar's trail follows its value, per second (HUD-056, UIS-036).";
    target_hp_from_events: bool = true, "hud.target.hp_from_events", switch(V::Bool), "Update the target HP from entity and attack events.";
    target_damaged_colour: u32 = 0xffffffffu32, "hud.target.damaged_colour", constant(colour()), "Damage information line colour.";
    target_healed_colour: u32 = 0xff6565ffu32, "hud.target.healed_colour", constant(colour()), "Healing information line colour.";
    target_ring_part: u16 = 1u16, "hud.target.ring_part", constant(V::int(0, U16)), "Target marker mesh part used for the ground ring.";
    names_balloon_plate: bool = false, "hud.names.balloon_plate", switch(V::Bool), "Show a character’s full name plate while its speech balloon is visible.";
    world_text_pass: WorldTextPass = WorldTextPass::Overlay, "hud.world_text.pass", switch(V::enumeration(&["overlay", "with_characters"])), "Stage for name plates and speech balloons.";
    plate_gap: f32 = 5.0, "hud.plate.gap", constant(nonnegative()), "Vertical gap between plate lines, in pixels.";
    plate_head_raise: f32 = 0.1, "hud.plate.head_raise", constant(nonnegative()), "Fraction of height added to the plate anchor.";
    gm_level: u8 = 2u8, "hud.gm_level", constant(V::int(0, U8)), "Minimum GM level for entity debug name plate lines.";
    plate_clan_min_grade: u8 = 2u8, "hud.plate.clan_min_grade", constant(V::int(1, 12)), "Minimum clan type for the clan name line.";
    plate_symbol_offset: f32 = 10.0, "hud.plate.symbol_offset", constant(nonnegative()), "Horizontal offset of the clan symbol, in pixels.";
    plate_player_load: f32 = 10.0, "hud.plate.player.load", constant(nonnegative()), "Player plate load distance.";
    plate_player_unload_from: f32 = 20.0, "hud.plate.player.unload_from", constant(nonnegative()), "Lower threshold of the player plate unload band.";
    plate_npc_load: f32 = 10.0, "hud.plate.npc.load", constant(nonnegative()), "NPC plate load distance.";
    plate_npc_unload_from: f32 = 20.0, "hud.plate.npc.unload_from", constant(nonnegative()), "Lower threshold of the NPC plate unload band.";
    plate_npc_distance: f32 = 48.0, "hud.plate.npc_distance", constant(nonnegative()), "Camera distance limit for NPC plates, zero is unlimited.";
    balloon_range: f32 = 4.0, "hud.balloon.range", constant(nonnegative()), "Maximum speaker distance for balloons, in metres.";
    balloon_width: f32 = 280.0, "hud.balloon.width", constant(positive()), "Balloon wrap width, in pixels.";
    balloon_per_byte: f32 = 0.2, "hud.balloon.per_byte", constant(nonnegative()), "Balloon duration per UTF-8 byte.";
    npc_shout_interval: f32 = 60.0, "hud.npc_shout.interval", constant(positive()), "Time between NPC shouts, in seconds.";
    combat_damage_lines: DamageLines = DamageLines::AttackResult, "hud.combat.damage_lines", switch(V::enumeration(&["attack_result", "target_hp"])), "Source of damage information lines.";
    combat_missed_skills: bool = true, "hud.combat.missed_skills", switch(V::Bool), "Print the missed line for an own cast's missed entry (SKC-054, HUD-090).";
    floating_max: u32 = 39_999u32, "hud.floating.max", constant(V::int(0, U32)), "Maximum displayed floating number.";
    floating_mode: FloatingMode = FloatingMode::Effects, "hud.floating.mode", switch(V::enumeration(&["effects", "text"])), "Floating number presentation.";
    floating_rise: f32 = 1.0, "hud.floating.rise", constant(nonnegative()), "Floating number rise rate, in metres per second.";
    floating_life: f32 = 1.0, "hud.floating.life", constant(nonnegative()), "Floating number lifetime, in seconds.";
    floating_fade: f32 = 0.3, "hud.floating.fade", constant(nonnegative()), "Floating number fade time, in seconds.";
    blocks_hide_chat: bool = true, "blocks.hide_chat", switch(V::Bool), "Hide chat from blocked senders.";
    chat_gm_colour: u32 = 0xffcd9bffu32, "hud.chat.gm_colour", constant(colour()), "Colour override for GM chat.";
    chat_gm_reply_colour: u32 = 0xffff_ff00u32, "hud.chat.gm_reply_colour", constant(colour()), "Colour of a GM command's answer in the chat window (GM-015).";
    chat_gm_refused_colour: u32 = 0xffff_8080u32, "hud.chat.gm_refused_colour", constant(colour()), "Colour of a refused GM command's answer in the chat window (GM-015).";
    chat_filter_lowercase: bool = false, "hud.chat.filter_lowercase", switch(V::Bool), "Lowercase chat lines that match the word filter.";
    chat_filter_on_arrival: bool = false, "hud.chat.filter_on_arrival", switch(V::Bool), "Apply channel visibility when a line arrives.";
    chat_reset_on_zone: bool = false, "hud.chat.reset_on_zone", switch(V::Bool), "Select the first sending channel on a zone change that reloads the world.";
    chat_garble_enemy: bool = false, "hud.chat.garble_enemy", switch(V::Bool), "Garble enemy chat where the channel enables it.";
    chat_scrollback: u32 = 255u32, "hud.chat.scrollback", constant(V::int(0, U32)), "Maximum lines retained per chat output.";
    chat_age: f32 = 20.0, "hud.chat.age", constant(nonnegative()), "Line lifetime in fading views, in seconds.";
    chat_fade: f32 = 5.0, "hud.chat.fade", constant(nonnegative()), "Line fade duration, in seconds.";
    chat_max_input: u16 = 128u16, "hud.chat.max_input", constant(V::int(0, 512)), "Chat entry limit in bytes.";
    chat_repeat_count: u16 = 3u16, "hud.chat.repeat_count", constant(V::int(0, U16)), "Send history kept for repeat blocking.";
    chat_history: u8 = 0u8, "hud.chat.history", constant(V::int(0, 50)), "Number of input history entries.";
    chat_whisper_plain: WhisperPlain = WhisperPlain::Partner, "hud.chat.whisper_plain", switch(V::enumeration(&["partner", "first_word", "first_word_cut"])), "How an unprefixed whisper selects its recipient.";
    cmd_max_words: u8 = 4u8, "hud.cmd.max_words", constant(V::int(1, U8)), "Maximum words in a command.";
    cmd_multi_word: bool = true, "hud.cmd.multi_word", switch(V::Bool), "Allow multi-word command names.";
    cmd_print_colour: u32 = 0xffffff00u32, "hud.cmd.print_colour", constant(colour()), "Colour for the print command.";
    cmd_category_colour: u32 = 0xffffff00u32, "hud.cmd.category_colour", constant(colour()), "Command category colour.";
    cmd_entry_colour: u32 = 0xffc6c6fbu32, "hud.cmd.entry_colour", constant(colour()), "Command entry colour.";
    cmd_tooltip_colour: u32 = 0xff80ff80u32, "hud.cmd.tooltip_colour", constant(colour()), "Command tooltip colour.";
    info_max_width: f32 = 0.3, "hud.info.max_width", constant(V::float(0.0, 1.0)), "Maximum information box width as a fraction of the viewport.";
    whisper_x: f32 = 100.0, "hud.whisper.x", constant(V::float(-16_384.0, 16_384.0)), "Initial whisper window x position, in pixels.";
    whisper_above_bottom: f32 = 300.0, "hud.whisper.above_bottom", constant(V::float(-16_384.0, 16_384.0)), "Initial whisper window offset from the bottom, in pixels.";
    whisper_friend_name: u32 = 0xff80ff80u32, "hud.whisper.friend.name", constant(colour()), "Friend name colour in a whisper window.";
    whisper_friend_text: u32 = 0xff80ff80u32, "hud.whisper.friend.text", constant(colour()), "Friend message colour in a whisper window.";
    whisper_other_name: u32 = 0xff80ffffu32, "hud.whisper.other.name", constant(colour()), "Other name colour in a whisper window.";
    whisper_other_text: u32 = 0xffffff00u32, "hud.whisper.other.text", constant(colour()), "Other message colour in a whisper window.";
    whisper_max: u16 = 8u16, "hud.whisper.max", constant(V::int(1, 64)), "Maximum open or folded whisper partners.";
    top_notice_gap: f32 = 10.0, "hud.top_notice.gap", constant(nonnegative()), "Minimum gap between HP bar and top notice, in pixels.";
    top_notice_max: u16 = 32u16, "hud.top_notice.max", constant(V::int(0, U16)), "Maximum entries in the top notice queue.";
    top_notice_hold: f32 = 7.0, "hud.top_notice.hold", constant(nonnegative()), "Hold time for a short queue-zero notice.";
    top_notice_hold_long: f32 = 2.0, "hud.top_notice.hold_long", constant(nonnegative()), "Hold time before a long queue-zero notice scrolls.";
    top_notice_speed: f32 = 75.0, "hud.top_notice.speed", constant(positive()), "Top notice scroll speed, in pixels per second.";
    top_notice_fade: f32 = 0.5, "hud.top_notice.fade", constant(nonnegative()), "Top notice fade duration, in seconds.";
    centre_y: f32 = 20.0, "hud.centre.y", constant(nonnegative()), "Centre message top, in pixels.";
    centre_speed: f32 = 100.0, "hud.centre.speed", constant(positive()), "Centre message scroll speed, in pixels per second.";
    centre_life: f32 = 60.0, "hud.centre.life", constant(nonnegative()), "Centre message lifetime, in seconds.";
    ticker_speed: f32 = 50.0, "hud.ticker.speed", constant(positive()), "Ticker scroll speed, in pixels per second.";
    ticker_inset: f32 = 2.0, "hud.ticker.inset", constant(nonnegative()), "Ticker pass inset as a multiple of font pixel size.";
    ticker_life: f32 = 20.0, "hud.ticker.life", constant(nonnegative()), "Ticker lifetime, in seconds.";
    banner_y: f32 = 90.0, "hud.banner.y", constant(nonnegative()), "Banner top, in pixels.";
    banner_arrival_on_enter: bool = true, "hud.banner.arrival_on_enter", switch(V::Bool), "Show the zone arrival banner on world entry.";
    notice_y: f32 = 10.0, "hud.notice.y", constant(V::float(-16_384.0, 16_384.0)), "Server notice window top, in pixels.";
    minimap_attached: bool = true, "hud.minimap.attached", switch(V::Bool), "Move the minimap with the HP bar.";
    minimap_start_visible: bool = false, "hud.minimap.start_visible", switch(V::Bool), "Show the minimap on world entry into a zone that has a map.";
    minimap_zoom: f32 = 6.0, "hud.minimap.zoom", constant(V::float(1.0, 256.0)), "Initial minimap zoom.";
    minimap_zoom_step: f32 = 0.2, "hud.minimap.zoom_step", constant(V::float(POSITIVE, 256.0)), "Minimap zoom change per step.";
    minimap_zoom_min: f32 = 1.0, "hud.minimap.zoom_min", constant(V::float(1.0, 256.0)), "Minimum minimap zoom.";
    minimap_zoom_max: f32 = 6.0, "hud.minimap.zoom_max", constant(V::float(1.0, 256.0)), "Maximum minimap zoom.";
    minimap_repeat: f32 = 0.1, "hud.minimap.repeat", constant(V::float(POSITIVE, 60.0)), "Minimap zoom repeat period, in seconds.";
    minimap_arrow_colour: u32 = 0xff00ff00u32, "hud.minimap.arrow_colour", constant(colour()), "Player arrow colour.";
    minimap_arrow_divisor: f32 = 30.0, "hud.minimap.arrow_divisor", constant(positive()), "Divides minimap image height to get the arrow size.";
    minimap_dot: f32 = 2.0, "hud.minimap.dot", constant(nonnegative()), "Minimap dot size, in pixels.";
    minimap_dot_border: f32 = 4.0, "hud.minimap.dot_border", constant(nonnegative()), "Minimap dot border size, in pixels.";
    plate_dead_players: bool = false, "hud.plate.dead_players", switch(V::Bool), "Keep plates for dying and dead players.";
    death_killed_by_strikes_only: bool = false, "hud.death.killed_by_strikes_only", switch(V::Bool), "Require a killing basic strike for the killer line.";
    respawn_scroll_zones_excluded: Vec<u16> = Vec::<u16>::new(), "hud.respawn.scroll_zones_excluded", constant(super::profile_fields::array(V::int(1, i64::from(u16::MAX)), crate::value::MAX_LIST_ITEMS)), "Zones in which the resurrection scroll choice is withheld.";
    death_line_interval: f32 = 5.0, "hud.death.line_interval", constant(nonnegative()), "Minimum time between death information lines.";
    respawn_row_height: f32 = 20.0, "hud.respawn.row_height", constant(positive()), "Resurrection list row height, in pixels.";
});

macro_rules! profile_enum {
    ($name:ident { $($variant:ident => $value:literal),+ }) => {
        #[derive(Debug, Clone, Copy, serde::Deserialize, PartialEq, Eq)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }

        impl From<$name> for ProfileValue {
            fn from(value: $name) -> Self {
                match value { $($name::$variant => $value.into()),+ }
            }
        }
    }
}

profile_enum!(WorldTextPass { Overlay => "overlay", WithCharacters => "with_characters" });
profile_enum!(TargetClearDead { Death => "death", Corpse => "corpse" });
profile_enum!(BlinkShape { Square => "square", Triangle => "triangle" });

pub fn banner_line_gap(profile: &Profile) -> Option<f32> {
    read(profile, "hud.banner.line_gap")
}

profile_enum!(DamageLines { AttackResult => "attack_result", TargetHp => "target_hp" });
profile_enum!(FloatingMode { Effects => "effects", Text => "text" });
profile_enum!(WhisperPlain { Partner => "partner", FirstWord => "first_word", FirstWordCut => "first_word_cut" });

impl HudSettings {
    pub fn alerts_enabled(profile: &Profile) -> bool {
        profile.bool("hud.alerts.enabled").unwrap_or(true)
    }

    pub fn minimap_alpha_steps(profile: &Profile) -> u8 {
        read(profile, "hud.minimap.alpha_steps").unwrap_or(7)
    }

    pub fn buffs_per_row(profile: &Profile) -> u16 {
        read(profile, "hud.buffs.per_row").unwrap_or(20)
    }
}

pub fn buffs_attach_to(profile: &Profile) -> Option<&str> {
    profile.str("hud.buffs.attach_to")
}

pub fn target_marker(profile: &Profile) -> Option<&str> {
    profile.str("hud.target.marker")
}

pub fn minimap_arrow(profile: &Profile) -> Option<&str> {
    profile.str("hud.minimap.arrow")
}

pub fn respawn_scroll_rule(profile: &Profile) -> Option<&str> {
    profile.str("hud.respawn.scroll_rule")
}

pub fn plate_unload_to(profile: &Profile, category: PlateCategory) -> Option<f32> {
    let key = match category {
        PlateCategory::Player => "hud.plate.player.unload_to",
        PlateCategory::Npc => "hud.plate.npc.unload_to",
    };
    read(profile, key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlateCategory {
    Player,
    Npc,
}

pub fn npc_shout_channel(profile: &Profile) -> &str {
    profile.str("hud.npc_shout.channel").unwrap_or("shout")
}

pub fn chat_newline(profile: &Profile) -> &str {
    profile.str("hud.chat.newline").unwrap_or("_")
}

pub fn chat_command_prefix(profile: &Profile) -> &str {
    profile.str("hud.chat.command_prefix").unwrap_or("/")
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    register_scalars(schema)?;
    for (key, ty, description) in [
        (
            "hud.banner.line_gap",
            nonnegative(),
            "Banner line top-to-top gap in pixels. Defaults to the banner font's line height.",
        ),
        ("hud.target.marker", V::asset_id(), "Target marker shape mesh."),
        ("hud.minimap.arrow", V::asset_id(), "Player arrow texture."),
        (
            "hud.buffs.attach_to",
            super::profile_fields::symbol(64),
            "Window the buff bar attaches to.",
        ),
        (
            "hud.respawn.scroll_rule",
            super::profile_fields::symbol(64),
            "Client rule that accepts respawn scroll skills (respawn_scroll).",
        ),
        (
            "hud.plate.player.unload_to",
            nonnegative(),
            "Upper distance of the player plate unload band.",
        ),
        (
            "hud.plate.npc.unload_to",
            nonnegative(),
            "Upper distance of the NPC plate unload band.",
        ),
        (
            "hud.chat.whisper_fail_select",
            super::profile_fields::symbol(64),
            "Channel selected when the whisper partner is not found.",
        ),
        (
            "hud.chat.label_control",
            rows::control(),
            "Separate control for the selected channel's label.",
        ),
        (
            "hud.chat.snap",
            nonnegative(),
            "Chat edge snap distance in pixels.",
        ),
        (
            "hud.info.snap",
            nonnegative(),
            "Information box edge snap distance in pixels.",
        ),
        (
            "hud.info.dock",
            nonnegative(),
            "Distance in pixels at which the information box docks.",
        ),
    ] {
        schema.register(Entry::binding(
            key,
            optional(ty),
            ProfileValue::Unset,
            description,
        ))?;
    }
    for (key, ty, default, description) in [
        (
            "hud.npc_shout.channel",
            super::profile_fields::symbol(64),
            "shout",
            "Channel for NPC shout lines.",
        ),
        (
            "hud.chat.newline",
            V::string(4),
            "_",
            "Replacement for line feeds in chat.",
        ),
        (
            "hud.chat.command_prefix",
            V::string(4),
            "/",
            "Prefix for chat commands.",
        ),
    ] {
        schema.register(Entry::binding(key, ty, default, description))?;
    }
    rows::register(schema)?;
    windows::register(schema)
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    // TODO(engine #1, TBL-004): switch the bounded key to u8 when narrow table keys land.
    let schema = Schema::new(vec![
        ColumnDef::scalar(
            "type",
            ScalarType::Int {
                ty: IntType::U32,
                min: Some(0),
                max: Some(U8.into()),
            },
        )
        .key(),
        ColumnDef::scalar("text", ScalarType::Text),
    ])
    .map_err(|error| DeclareError::Schema {
        table: NPC_SHOUTS.into(),
        error,
    })?;
    tables.declare(NPC_SHOUTS, schema)?;
    let schema = Schema::new(vec![
        ColumnDef::scalar("id", ScalarType::int(IntType::U32)).key(),
        ColumnDef::scalar(
            "icon",
            ScalarType::Asset {
                kinds: vec!["texture".into()],
            },
        )
        .nullable(),
    ])
    .map_err(|error| DeclareError::Schema {
        table: "skills".into(),
        error,
    })?;
    tables.declare("skills", schema)
}

pub fn open_npc_shouts(profile: &Profile, source: &dyn ProfileSource) -> Result<Table, TableOpenError> {
    profile.tables().open_from(source, NPC_SHOUTS)
}

impl NpcShouts {
    pub fn text(&self, npc_type: u8) -> Option<&str> {
        self.get(u32::from(npc_type)).map(|row| row.text)
    }
}

pub fn open_chat_filter(profile: &Profile, source: &dyn ProfileSource) -> Result<Table, TableOpenError> {
    profile.tables().open_from(source, CHAT_FILTER)
}

pub(crate) fn validate(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    let hud = HudSettings::from_profile(profile);
    let mut invalid = |key: &str, text: &str| {
        problems.push(Problem::key(FILE, key, ProblemKind::Invalid(text.to_owned())));
    };
    if chat_command_prefix(profile).is_empty() {
        invalid("chat.command_prefix", "prefix must not be empty");
    }
    if hud.minimap_zoom_min > hud.minimap_zoom_max {
        invalid("minimap.zoom_min", "minimum zoom exceeds maximum zoom");
    }
    if buffs_icon(profile).iter().any(|size| size.fract() != 0.0) {
        invalid("buffs.icon", "expected two whole pixel sizes");
    }
    for (key, size) in [
        ("buffs.above_mail", hud.buffs_above_mail),
        ("minimap.dot", hud.minimap_dot),
        ("minimap.dot_border", hud.minimap_dot_border),
        ("hp_bar.snap", hud.hp_bar_snap),
    ] {
        if size.fract() != 0.0 {
            invalid(key, "expected a whole pixel size");
        }
    }
    for (category, key, min) in [
        (
            PlateCategory::Player,
            "plate.player.unload_to",
            hud.plate_player_unload_from,
        ),
        (
            PlateCategory::Npc,
            "plate.npc.unload_to",
            hud.plate_npc_unload_from,
        ),
    ] {
        if plate_unload_to(profile, category).is_some_and(|max| max < min) {
            invalid(key, "unload upper distance is smaller than its lower distance");
        }
    }
    for (key, id, kind) in [
        ("target.marker", target_marker(profile), "mesh"),
        ("minimap.arrow", minimap_arrow(profile), "texture"),
    ] {
        if let Some(id) = id {
            check_asset(source, FILE, key, id, kind, problems);
        }
    }
    rows::validate(profile, source, problems);
    validate_alert_sounds(profile, source, problems);
    let complete = source.is_complete() && problems.is_empty();
    windows::validate(profile, complete, problems);
}

fn validate_alert_sounds(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    let sounds = alerts_sounds(profile);
    if !source.is_complete() || sounds == AlertSounds::default() {
        return;
    }
    let table = profile.tables().open_from(source, "sound");
    for (key, id) in [
        ("alerts.sounds.death", sounds.death),
        ("alerts.sounds.attacked", sounds.attacked),
    ] {
        if id == 0 {
            continue;
        }
        let message = match &table {
            Ok(table) if table.get(id).is_some() => continue,
            Ok(_) => format!("unknown sound {id}"),
            Err(error) => error.to_string(),
        };
        problems.push(Problem::key(FILE, key, ProblemKind::Invalid(message)));
    }
}
