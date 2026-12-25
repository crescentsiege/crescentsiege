//! Ordered rules and structured values from hud.toml.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::table::ids;
use serde::Deserialize;

use super::{FILE, U8, U16, U32, colour, nonnegative, positive};
use crate::engine::profile_fields::{array, map, read, record, symbol};
use crate::{
    Entry, Problem, ProblemKind, Profile, ProfileSchema, ProfileSource, ProfileValue as P, RegisterError,
    ValueType as V,
};

const MAX_LIST: u32 = crate::value::MAX_LIST_ITEMS;
const WHITE: u32 = 0xffffffff;
const YELLOW: u32 = 0xffffff00;

pub(super) fn control() -> V {
    V::string(255)
}

fn uint8() -> V {
    V::int(0, U8)
}

fn uint16() -> V {
    V::int(0, U16)
}

fn uint32() -> V {
    V::int(0, U32)
}

fn record_value(fields: &[(&str, P)]) -> P {
    P::Record(
        fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    )
}

fn empty() -> P {
    P::List(Vec::new())
}

fn strings(values: &[&str]) -> P {
    values.to_vec().into()
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    #[serde(rename = "self")]
    SelfPlayer,
    PlayerEnemy,
    PlayerAlly,
    NpcEnemy,
    NpcAlly,
    NpcNeutral,
}

const RELATIONS: &[&str] = &[
    "self",
    "player_enemy",
    "player_ally",
    "npc_enemy",
    "npc_ally",
    "npc_neutral",
];

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelationUse {
    Target,
    Name,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct NeutralType {
    pub zones: Vec<u16>,
    pub uses: Vec<RelationUse>,
    pub min_type: u8,
    #[serde(default)]
    pub nations: Vec<u8>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Alias {
    pub zones: Vec<u16>,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AlertSounds {
    pub death: u32,
    pub attacked: u32,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct MpSet {
    pub classes: Vec<u16>,
    pub used: String,
    pub gained: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct VitalLayer {
    pub control: String,
    pub layer: u8,
    #[serde(default)]
    pub delay: f32,
    #[serde(default = "vitals_rate")]
    pub rate: f32,
    pub effect: Option<u32>,
}

fn vitals_rate() -> f32 {
    100.0
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct BonusEffect {
    pub times: u16,
    pub effect: u32,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub struct LevelColour {
    pub min: i32,
    pub max: i32,
    pub colour: u32,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TargetObject {
    pub kind: u16,
    pub nation: Option<u8>,
    pub name: String,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RingGround {
    #[default]
    Vertex,
    Centre,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
pub struct MarkerClass {
    pub width: f32,
    pub height: f32,
    pub lift: f32,
    #[serde(default)]
    pub ring_ground: RingGround,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ClassZoom {
    pub classes: Vec<u16>,
    pub zoom: f32,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TextEffect {
    None,
    Shadow,
    Drop,
    Outline,
}

impl TextEffect {
    pub fn value_type() -> V {
        V::enumeration(&["none", "shadow", "drop", "outline"])
    }

    pub fn from_profile(profile: &Profile, key: &str) -> Self {
        read(profile, key).unwrap_or(Self::None)
    }

    pub const fn offsets(self) -> &'static [[f32; 2]] {
        match self {
            Self::None => &[],
            Self::Shadow => &[[-1.0, -1.0], [1.0, 1.0]],
            Self::Drop => &[[1.0, 1.0], [2.0, 2.0]],
            Self::Outline => &[
                [-1.0, -1.0],
                [0.0, -1.0],
                [1.0, -1.0],
                [-1.0, 0.0],
                [1.0, 0.0],
                [-1.0, 1.0],
                [0.0, 1.0],
                [1.0, 1.0],
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub role: String,
    pub size: f32,
    pub bold: bool,
    pub colour: u32,
    pub effect: TextEffect,
}

#[derive(Debug, Default, Deserialize)]
struct StyleOverride {
    role: Option<String>,
    size: Option<f32>,
    bold: Option<bool>,
    colour: Option<u32>,
    effect: Option<TextEffect>,
}

macro_rules! text_styles {
    ($($style:ident, $key:literal, $role:literal, $size:expr, $bold:expr, $colour:expr, $effect:ident, $name:literal;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum TextStyleRole { $($style,)* }

        impl TextStyleRole {
            pub fn style(self, profile: &Profile) -> TextStyle {
                let (key, mut style) = match self {
                    $(Self::$style => ($key, TextStyle { role: $role.to_owned(), size: $size, bold: $bold,
                        colour: $colour, effect: TextEffect::$effect }),)*
                };
                if let Some(value) = read::<StyleOverride>(profile, key) {
                    style.role = value.role.unwrap_or_else(|| "ui".into());
                    style.size = value.size.unwrap_or(style.size);
                    style.bold = value.bold.unwrap_or(style.bold);
                    style.colour = value.colour.unwrap_or(style.colour);
                    style.effect = value.effect.unwrap_or(TextEffect::None);
                }
                style
            }
        }

        fn register_styles(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
            let ty = record(&[], &[
                ("role", symbol(64)), ("size", nonnegative()), ("bold", V::Bool),
                ("colour", colour()), ("effect", TextEffect::value_type()),
            ]);
            $(schema.register(Entry::constant($key, ty.clone(), record_value(&[
                ("role", $role.into()), ("size", $size.into()), ("bold", $bold.into()),
                ("colour", $colour.into()), ("effect", $name.into()),
            ]), "Font style and ARGB colour for HUD text."))?;)*
            Ok(())
        }
    };
}

text_styles! {
    TargetName, "hud.target.name_style", "name_plate", 0.0, false, WHITE, Drop, "drop";
    PlateName, "hud.plate.name_style", "name_plate", 12.0, false, WHITE, Shadow, "shadow";
    PlateTitle, "hud.plate.title_style", "name_plate", 12.0, true, 0xffffffc6u32, Shadow, "shadow";
    PlateClan, "hud.plate.clan_style", "name_plate", 12.0, true, WHITE, Shadow, "shadow";
    PlateInfo, "hud.plate.info_style", "name_plate", 12.0, true, 0xff00ff00u32, Shadow, "shadow";
    PlateReport, "hud.plate.report_style", "name_plate", 12.0, true, 0xffffffc6u32, Shadow, "shadow";
    NpcTitle, "hud.plate.npc_title_style", "name_plate", 12.0, false, WHITE, Shadow, "shadow";
    Balloon, "hud.balloon.style", "balloon", 12.0, false, WHITE, Shadow, "shadow";
    Floating, "hud.floating.style", "damage", 14.0, true, WHITE, Outline, "outline";
    TopNotice, "hud.top_notice.style", "notice", 0.0, true, WHITE, Outline, "outline";
    Centre, "hud.centre.style", "notice", 20.0, true, YELLOW, Shadow, "shadow";
    Ticker, "hud.ticker.style", "notice", 12.0, true, YELLOW, Outline, "outline";
    Banner, "hud.banner.style", "banner", 33.0, true, WHITE, None, "none";
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct FloatingColours {
    pub dealt: u32,
    pub taken: u32,
    pub healed: u32,
}

impl Default for FloatingColours {
    fn default() -> Self {
        Self {
            dealt: YELLOW,
            taken: 0xffff4040,
            healed: 0xff4080ff,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ColourRule {
    pub when: String,
    pub colour: u32,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub on_top: bool,
    pub dot: Option<u16>,
    pub border: Option<u16>,
    pub border_colour: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum ColourRulesInput {
    Rows(Vec<ColourRule>),
    WithDefault { default: u32, rules: Vec<ColourRule> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColourRules {
    pub default: u32,
    pub rules: Vec<ColourRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColourRuleUse {
    Target,
    PlayerPlate,
    NpcPlate,
    Minimap,
}

impl ColourRuleUse {
    fn key(self) -> &'static str {
        match self {
            Self::Target => "hud.target.colours",
            Self::PlayerPlate => "hud.plate.player_colours",
            Self::NpcPlate => "hud.plate.npc_colours",
            Self::Minimap => "hud.minimap.colours",
        }
    }

    fn fallback(self) -> u32 {
        if self == Self::NpcPlate { 0xffc0c0ff } else { WHITE }
    }

    pub fn colours(self, profile: &Profile) -> ColourRules {
        match read(profile, self.key()) {
            Some(ColourRulesInput::WithDefault { default, rules }) => ColourRules { default, rules },
            Some(ColourRulesInput::Rows(rules)) => ColourRules {
                default: self.fallback(),
                rules,
            },
            None => ColourRules {
                default: self.fallback(),
                rules: self
                    .defaults()
                    .iter()
                    .map(|(when, colour, on_top)| ColourRule {
                        when: (*when).into(),
                        colour: *colour,
                        hidden: false,
                        on_top: *on_top,
                        dot: None,
                        border: (self == Self::Minimap && *when == "event").then_some(5),
                        border_colour: (self == Self::Minimap && *when == "event").then_some(WHITE),
                    })
                    .collect(),
            },
        }
    }

    fn defaults(self) -> &'static [(&'static str, u32, bool)] {
        match self {
            Self::Target => &[
                ("player_enemy", 0xffff4040, false),
                ("player_ally", 0xff6b9fff, false),
                ("npc_enemy", 0xffff6060, false),
                ("npc_ally", 0xff1064ff, false),
                ("npc_neutral", 0xff1064ff, false),
            ],
            Self::PlayerPlate => &[
                ("self", 0xff64d2ff, false),
                ("player_enemy", 0xffff6060, false),
                ("player_ally", 0xff8080ff, false),
                ("friend", 0xff80ff80, false),
                ("clan_duty:100", 0xff00ff00, false),
                ("title:1", 0xffffffc6, false),
                ("party", 0xffffff00, false),
            ],
            Self::NpcPlate => &[
                ("npc_enemy", 0xffff8080, false),
                ("npc_neutral", 0xffc0c0ff, false),
            ],
            Self::Minimap => &[
                ("npc_enemy", 0xff800000, false),
                ("npc_ally", 0xff00a0ff, false),
                ("npc_neutral", 0xff00a0ff, false),
                ("player_enemy", 0xffff4040, false),
                ("player_enemy & clan_war", 0xffff00ff, false),
                ("player_ally", 0xff0040ff, false),
                ("player_ally & own_clan", 0xff00ff00, false),
                ("party", 0xffffff00, true),
                ("event", 0xffffffff, true),
            ],
        }
    }
}

const COLOUR_RULE_USES: [ColourRuleUse; 4] = [
    ColourRuleUse::Target,
    ColourRuleUse::PlayerPlate,
    ColourRuleUse::NpcPlate,
    ColourRuleUse::Minimap,
];

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChatProtocolChannel {
    Say,
    Shout,
    Whisper,
    Nation,
    Gm,
    Party,
    Clan,
    Alliance,
    Command,
    Stall,
}

const CHAT_PROTOCOL_CHANNELS: &[&str] = &[
    "say", "shout", "whisper", "nation", "gm", "party", "clan", "alliance", "command", "stall",
];

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChatRoute {
    #[default]
    Chat,
    Info,
    Whisper,
    TopNotice,
    Centre,
    Ticker,
    Drop,
}

const CHAT_ROUTES: &[&str] = &[
    "chat",
    "info",
    "whisper",
    "top_notice",
    "centre",
    "ticker",
    "drop",
];

fn yes() -> bool {
    true
}
fn white() -> u32 {
    WHITE
}
fn one() -> u16 {
    1
}
fn ordinary_queue() -> u8 {
    3
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
pub struct NoticeQueue {
    #[serde(default = "ordinary_queue")]
    pub queue: u8,
    #[serde(default = "one")]
    pub passes: u16,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ChatChannel {
    pub name: String,
    /// Protocol channels or HUD notice kind names.
    #[serde(default)]
    pub receive: Vec<String>,
    pub send: Option<ChatProtocolChannel>,
    #[serde(default)]
    pub prefix: String,
    #[serde(default = "white")]
    pub colour: u32,
    pub label: Option<String>,
    pub button: Option<String>,
    pub filter_toggle: Option<String>,
    #[serde(default = "yes")]
    pub shown: bool,
    pub blocked_text: Option<String>,
    pub requires: Option<String>,
    #[serde(default = "yes")]
    pub balloon: bool,
    #[serde(default = "yes")]
    pub word_filter: bool,
    #[serde(default)]
    pub garble: bool,
    #[serde(default = "yes")]
    pub gm_colour: bool,
    #[serde(default = "yes")]
    pub repeat_block: bool,
    #[serde(default)]
    pub route: ChatRoute,
    pub notice: Option<NoticeQueue>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ChatView {
    pub hide: Vec<String>,
    pub output_only: bool,
    pub fade: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ChatTab {
    pub button: String,
    pub channels: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoticeShow {
    Top,
    Centre,
    Ticker,
    Banner,
    Chat,
    Info,
    Box,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct NoticeKind {
    pub show: NoticeShow,
    #[serde(flatten)]
    pub timing: NoticeQueue,
    #[serde(default = "white")]
    pub colour: u32,
    #[serde(default)]
    pub named: bool,
    pub channel: Option<String>,
    #[serde(default)]
    pub word_filter: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    WhisperTarget,
    WhisperName,
    Emote,
    Posture,
    Gait,
    Location,
    Exit,
    Window,
    WindowOpen,
    WindowKeep,
    Gm,
    /// HUD-118 (Q-2057): one press of the INP-030 action `arg` names.
    Input,
    Server,
    Print,
    Social,
    #[serde(rename = "wkc.duel")]
    Duel,
    #[serde(rename = "wkc.arena.leave")]
    ArenaLeave,
    #[serde(rename = "wkc.report")]
    Report,
    #[serde(rename = "wkc.report_list")]
    ReportList,
    #[serde(rename = "wkc.question")]
    Question,
    #[serde(rename = "wkc.ruler")]
    Ruler,
    Companion,
    FreeCamera,
    FreeFactor,
    GmTemplate,
    None,
    Command,
    ConfirmWindow,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DragHandle {
    pub control: String,
    #[serde(default)]
    pub views: Vec<u8>,
}

fn drag_handles() -> V {
    array(
        record(&[("control", control())], &[("views", array(uint8(), 256))]),
        MAX_LIST,
    )
}

/// The edge of the followed control a follow rule places from (HUD-108); `None` leaves the control's top and bottom
/// where they are (Q-2282).
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FollowEdge {
    Top,
    Bottom,
    None,
}

/// HUD-108 (Q-1886): `control`'s top becomes `to`'s `edge` plus `offset` px; with `keep_height` its bottom moves
/// with it, else the bottom stays. With `left` its left edge also becomes `to`'s left edge, its right staying
/// (Q-2018); with `right` its right edge becomes `to`'s right edge, its left staying (Q-2282).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct FollowRule {
    pub control: String,
    pub to: String,
    pub edge: FollowEdge,
    #[serde(default)]
    pub offset: i32,
    #[serde(default)]
    pub keep_height: bool,
    #[serde(default)]
    pub left: bool,
    #[serde(default)]
    pub right: bool,
}

fn follow_rules() -> V {
    array(
        record(
            &[
                ("control", control()),
                ("to", control()),
                ("edge", V::enumeration(&["top", "bottom", "none"])),
            ],
            &[
                ("offset", V::int(-U16, U16)),
                ("keep_height", V::Bool),
                ("left", V::Bool),
                ("right", V::Bool),
            ],
        ),
        MAX_LIST,
    )
}

const CHAT_ACTIONS: &[&str] = &[
    "whisper_target",
    "whisper_name",
    "emote",
    "posture",
    "gait",
    "location",
    "exit",
    "window",
    "window_open",
    "window_keep",
    "gm",
    "input",
    "server",
    "print",
    "social",
    "wkc.duel",
    "wkc.arena.leave",
    "wkc.report",
    "wkc.report_list",
    "wkc.question",
    "wkc.ruler",
    "companion",
    "free_camera",
    "free_factor",
    "gm_template",
    "none",
];

pub(in crate::engine) fn actions(taskbar: bool) -> V {
    let names = if taskbar {
        [CHAT_ACTIONS, &["command", "confirm_window"]].concat()
    } else {
        CHAT_ACTIONS.to_vec()
    };
    V::enumeration(&names)
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct WindowConfirmation {
    pub text: String,
    pub window: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ActionArgument {
    Emote(u16),
    Text(String),
    ConfirmWindow(WindowConfirmation),
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum ShowWhen {
    Term(String),
    Terms(Vec<String>),
}

fn show_when<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<String>, D::Error> {
    Ok(match ShowWhen::deserialize(de)? {
        ShowWhen::Term(term) => vec![term],
        ShowWhen::Terms(terms) => terms,
    })
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct TaskbarButton {
    pub control: String,
    pub action: Action,
    pub arg: Option<ActionArgument>,
    #[serde(default)]
    pub delay: f32,
    #[serde(default, deserialize_with = "show_when")]
    pub show_when: Vec<String>,
    #[serde(default)]
    pub off_zones: Vec<u16>,
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Prompt {
    #[default]
    Never,
    Always,
    UnlessPlayerTarget,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct CommandCategory {
    pub text: String,
    pub tooltip: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Command {
    pub word: String,
    pub action: Action,
    pub arg: Option<ActionArgument>,
    #[serde(default = "yes")]
    pub listed: bool,
    #[serde(default)]
    pub category: u8,
    pub tooltip: Option<String>,
    #[serde(default)]
    pub gm_level: u8,
    #[serde(default)]
    pub standing_only: bool,
    #[serde(default)]
    pub prompt: Prompt,
}

pub fn command_categories(profile: &Profile) -> Vec<CommandCategory> {
    read(profile, "hud.cmd.categories").unwrap_or_default()
}

fn default_chat_channels() -> P {
    P::List(
        [
            ("say", "", WHITE, "chat"),
            ("shout", "!", 0xfff86605, "chat"),
            ("whisper", "@", 0xffc0c000, "whisper"),
            ("nation", "", WHITE, "chat"),
            ("gm", "", WHITE, "chat"),
        ]
        .into_iter()
        .map(|(name, prefix, colour, route)| {
            record_value(&[
                ("name", name.into()),
                ("receive", strings(&[name])),
                ("send", name.into()),
                ("prefix", prefix.into()),
                ("colour", colour.into()),
                ("route", route.into()),
            ])
        })
        .chain(std::iter::once(record_value(&[
            ("name", "system".into()),
            ("route", "info".into()),
        ])))
        .collect(),
    )
}

fn default_vital_layers() -> P {
    P::List(
        [
            ("Progress_HP_lasting", 1, 0.3),
            ("Progress_HP_drop", 2, 0.0),
            ("Progress_HP_slow", 3, 0.0),
        ]
        .into_iter()
        .map(|(control, layer, delay)| {
            record_value(&[
                ("control", control.into()),
                ("layer", layer.into()),
                ("delay", delay.into()),
                ("rate", 100.0.into()),
            ])
        })
        .collect(),
    )
}

fn default_chat_views() -> P {
    P::List(vec![
        record_value(&[]),
        record_value(&[("hide", strings(&[]))]),
        record_value(&[("output_only", true.into()), ("fade", true.into())]),
        record_value(&[("hidden", true.into())]),
    ])
}

fn default_notices() -> P {
    record_value(&[
        ("gm", record_value(&[("show", "banner".into())])),
        ("system", record_value(&[("show", "banner".into())])),
    ])
}

macro_rules! fields {
    ($($method:ident: $type:ty, $key:literal, $ty:expr, $default:expr, $description:literal;)*) => {
        $(pub fn $method(profile: &Profile) -> $type {
            read(profile, $key).unwrap_or_default()
        })*

        fn register_fields(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
            $(schema.register(Entry::binding($key, $ty, $default, $description))?;)*
            Ok(())
        }
    }
}

fields! {
    neutral_nations: Vec<u8>, "hud.relation.neutral_nations", array(uint8(), MAX_LIST), empty(), "Nations that have a neutral NPC relation.";
    neutral_types: Vec<NeutralType>, "hud.relation.neutral_types", array(record(&[
        ("zones", array(uint16(), MAX_LIST)), ("uses", V::list(V::enumeration(&["target", "name"]), 1, MAX_LIST)),
        ("min_type", uint8()),
    ], &[("nations", array(uint8(), MAX_LIST))]), 16), empty(), "Zone, nation and NPC template type criteria for neutrality.";
    alerts_sounds: AlertSounds, "hud.alerts.sounds", record(&[], &[("death", uint32()), ("attacked", uint32())]),
        record_value(&[("death", 0.into()), ("attacked", 0.into())]), "Sound IDs for unfocused alerts. Zero disables the sound.";
    buffs_icon: [f32; 2], "hud.buffs.icon", V::list(positive(), 2, 2),
        vec![32.0, 32.0], "Icon width and height in pixels.";
    vitals_mp_sets: Vec<MpSet>, "hud.vitals.mp_sets", array(record(&[
        ("classes", V::list(uint16(), 1, MAX_LIST)), ("used", V::StringId), ("gained", V::StringId),
    ], &[]), 64), empty(), "Replacement MP information line strings by class.";
    vitals_layers: Vec<VitalLayer>, "hud.vitals.layers", array(record(&[
        ("control", control()), ("layer", uint8()),
    ], &[("delay", nonnegative()), ("rate", positive()), ("effect", uint32())]), 8),
        default_vital_layers(), "Ordered harmful status bar layers.";
    level_up_blink: Vec<String>, "hud.level_up.blink", array(control(), 32), empty(), "Task bar controls that blink on level-up.";
    exp_bonus_effects: Vec<BonusEffect>, "hud.exp.bonus_effects",
        array(record(&[("times", uint16()), ("effect", uint32())], &[]), 16), empty(), "Effects for experience bonus multipliers.";
    target_level_colours: Vec<LevelColour>, "hud.target.level_colours", array(record(&[
        ("min", V::int(-U16, U16)), ("max", V::int(-U16, U16)), ("colour", colour()),
    ], &[]), 64), empty(), "Target colours by relative level range.";
    target_level_colour_for: Vec<Relation>, "hud.target.level_colour_for", array(V::enumeration(RELATIONS), MAX_LIST),
        strings(&["npc_enemy"]), "Relations eligible for target level colours.";
    target_objects: Vec<TargetObject>, "hud.target.objects", array(record(&[
        ("kind", uint16()), ("name", V::StringId),
    ], &[("nation", uint8())]), 64), empty(), "Object event kinds and their target bar names.";
    target_marker_classes: Vec<MarkerClass>, "hud.target.marker_classes", V::list(record(&[
        ("width", positive()), ("height", positive()), ("lift", nonnegative()),
    ], &[("ring_ground", V::enumeration(&["vertex", "centre"]))]), 1, 256),
        P::List(vec![record_value(&[("width", 2.0.into()), ("height", 1.3.into()), ("lift", 0.1.into()), ("ring_ground", "vertex".into())])]),
        "Target marker scales by NPC marker class. Class zero is the fallback.";
    names_exempt: Vec<String>, "hud.names.exempt", array(V::enumeration(&["self", "player", "npc"]), 3),
        strings(&["self"]), "Character kinds whose plates remain visible when names are hidden.";
    names_keep: Vec<String>, "hud.names.keep", array(V::string(64), MAX_LIST), empty(), "Player plate marks that keep names visible.";
    plate_npc_title_types: Vec<u8>, "hud.plate.npc_title_types", array(uint8(), MAX_LIST), empty(), "NPC template types with titles. Empty means any type.";
    aliases: Vec<Alias>, "hud.alias", array(record(&[
        ("zones", array(uint16(), MAX_LIST)), ("names", array(V::StringId, 8)),
    ], &[]), 16), empty(), "Names substituted for enemy players by zone and nation.";
    plate_hide_social_zones: Vec<u16>, "hud.plate.hide_social_zones", array(uint16(), MAX_LIST),
        empty(), "Zones where other-nation player plates show only name and balloon, except for GMs.";
    plate_ranked: Vec<String>, "hud.plate.ranked", array(V::string(64), MAX_LIST),
        strings(&["party", "clan_duty:100", "clan_duty:1"]), "Marks eligible for unlimited player plate distance.";
    floating_colours: FloatingColours, "hud.floating.colours",
        record(&[], &[("dealt", colour()), ("taken", colour()), ("healed", colour())]), {
            let colours = FloatingColours::default();
            record_value(&[("dealt", colours.dealt.into()), ("taken", colours.taken.into()), ("healed", colours.healed.into())])
        }, "Floating number colours by combat event.";
    chat_channels: Vec<ChatChannel>, "hud.chat.channels", array(record(&[("name", symbol(64))], &[
        ("receive", array(symbol(64), MAX_LIST)), ("send", V::enumeration(CHAT_PROTOCOL_CHANNELS)),
        ("prefix", V::string(4)), ("colour", colour()), ("label", V::StringId), ("button", control()),
        ("filter_toggle", control()), ("shown", V::Bool), ("blocked_text", V::StringId), ("requires", V::string(64)),
        ("balloon", V::Bool), ("word_filter", V::Bool), ("garble", V::Bool), ("gm_colour", V::Bool),
        ("repeat_block", V::Bool), ("route", V::enumeration(CHAT_ROUTES)), ("notice", record(&[], &queue_fields())),
    ]), 32), default_chat_channels(), "Ordered chat channels and their input and routing policies.";
    chat_views: Vec<ChatView>, "hud.chat.views", V::list(record(&[], &[
        ("hide", array(control(), MAX_LIST)), ("output_only", V::Bool), ("fade", V::Bool), ("hidden", V::Bool),
    ]), 1, 256), default_chat_views(), "Views cycled by the chat and information box.";
    chat_max_size: [f32; 2], "hud.chat.max_size", V::list(V::float(0.0, 1.0), 2, 2),
        vec![0.6, 0.7], "Chat resize limits as viewport fractions.";
    chat_stretch: Vec<String>, "hud.chat.stretch", array(control(), MAX_LIST), empty(), "Controls that stretch when the chat or information box resizes.";
    chat_follow: Vec<FollowRule>, "hud.chat.follow", follow_rules(), empty(), "Ordered chat controls placed from another control's edge after each layout and resize.";
    info_follow: Vec<FollowRule>, "hud.info.follow", follow_rules(), empty(), "Ordered information box controls placed from another control's edge after each layout and resize.";
    chat_entry_controls: Vec<String>, "hud.chat.entry_controls", array(control(), MAX_LIST), empty(), "Controls visible only while the chat entry has focus.";
    chat_hit: Vec<String>, "hud.chat.hit", array(control(), 256), empty(), "Window hit control by chat view.";
    chat_pass_through: Vec<String>, "hud.chat.pass_through", array(control(), MAX_LIST), empty(), "Chat areas that pass unhandled presses through.";
    chat_drag_handles: Vec<DragHandle>, "hud.chat.drag_handles", drag_handles(), empty(), "Chat drag controls and their active views.";
    info_hit: Vec<String>, "hud.info.hit", array(control(), 256), empty(), "Window hit control by information box view.";
    info_pass_through: Vec<String>, "hud.info.pass_through", array(control(), MAX_LIST), empty(), "Information box areas that pass unhandled presses through.";
    info_drag_handles: Vec<DragHandle>, "hud.info.drag_handles", drag_handles(), empty(), "Information box drag controls and their active views.";
    chat_tabs: Vec<ChatTab>, "hud.chat.tabs", array(record(&[
        ("button", control()), ("channels", array(symbol(64), MAX_LIST)),
    ], &[]), 8), empty(), "Chat tabs and the channels they show.";
    commands: Vec<Command>, "hud.cmd.list", array(record(&[("word", V::StringId), ("action", actions(false))], &[
        ("arg", argument(false)), ("listed", V::Bool), ("category", V::int(0, 15)), ("tooltip", V::StringId),
        ("gm_level", uint8()), ("standing_only", V::Bool),
        ("prompt", V::enumeration(&["never", "always", "unless_player_target"])),
    ]), 256), empty(), "Localized command words and their actions.";
    taskbar_buttons: Vec<TaskbarButton>, "hud.taskbar.buttons", array(record(&[
        ("control", control()), ("action", actions(true)),
    ], &[
        ("arg", argument(true)), ("delay", V::float(0.0, 3600.0)),
        ("show_when", V::OneOf(vec![V::string(64), array(V::string(64), 16)])),
        ("off_zones", array(uint16(), 16)), ("confirm", V::StringId),
    ]), 32), empty(), "Task bar controls, actions and visibility conditions.";
    notices: BTreeMap<String, NoticeKind>, "hud.notices", map(symbol(64),
        record(&[("show", V::enumeration(&["top", "centre", "ticker", "banner", "chat", "info", "box"]))], &[
            ("queue", V::int(0, 3)), ("passes", V::int(1, U16)), ("colour", colour()),
            ("named", V::Bool), ("channel", symbol(64)), ("word_filter", V::Bool),
        ]), 32), default_notices(), "Notice kinds and their presentation or routing.";
    notice_tips: Vec<String>, "hud.notice.tips", array(V::StringId, 256), empty(), "String IDs for server notice tips.";
    minimap_zoom_by_class: Vec<ClassZoom>, "hud.minimap.zoom_by_class", array(record(&[
        ("classes", array(uint16(), 256)), ("zoom", V::float(1.0, 256.0)),
    ], &[]), 64), empty(), "Initial minimap zoom overrides by class.";
    minimap_hide_hidden_zones: Vec<u16>, "hud.minimap.hide_hidden_zones", array(uint16(), 256), empty(), "Zones that hide stealthed enemy dots.";
}

fn queue_fields() -> [(&'static str, V); 2] {
    [("queue", V::int(0, 3)), ("passes", V::int(1, U16))]
}

pub(in crate::engine) fn argument(taskbar: bool) -> V {
    let mut types = vec![uint16(), V::string(255)];
    if taskbar {
        types.push(record(&[("text", V::StringId), ("window", symbol(64))], &[]));
    }
    V::OneOf(types)
}

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    register_fields(schema)?;
    register_styles(schema)?;
    for usage in COLOUR_RULE_USES {
        let mut options = vec![("hidden", V::Bool)];
        if usage == ColourRuleUse::Minimap {
            options.push(("on_top", V::Bool));
            options.push(("dot", V::int(0, u16::MAX.into())));
            options.push(("border", V::int(0, u16::MAX.into())));
            options.push(("border_colour", colour()));
        }
        let rules = array(
            record(&[("when", V::string(255)), ("colour", colour())], &options),
            64,
        );
        let ty = V::OneOf(vec![
            rules.clone(),
            record(&[("default", colour()), ("rules", rules)], &[]),
        ]);
        let default = P::List(
            usage
                .defaults()
                .iter()
                .map(|(when, colour, on_top)| {
                    let mut fields = vec![("when", (*when).into()), ("colour", (*colour).into())];
                    if *on_top {
                        fields.push(("on_top", true.into()));
                    }
                    if usage == ColourRuleUse::Minimap && *when == "event" {
                        fields.push(("border", 5_i64.into()));
                        fields.push(("border_colour", WHITE.into()));
                    }
                    record_value(&fields)
                })
                .collect(),
        );
        schema.register(Entry::binding(
            usage.key(),
            ty,
            default,
            "Ordered HUD colour rules and optional fallback colour.",
        ))?;
    }
    Ok(())
}

fn mark(term: &str) -> bool {
    matches!(
        term,
        "friend"
            | "blocked"
            | "own_clan"
            | "allied_clan"
            | "clan_battle_opponent"
            | "clan_war"
            | "reported"
            | "event"
            | "hostile"
            | "party"
            | "in_party"
            | "party_leader"
            | "recruiting"
    ) || term.split_once(':').is_some_and(|(prefix, suffix)| {
        matches!(prefix, "clan_duty" | "title") && suffix.parse::<u16>().is_ok()
    })
}

pub(crate) fn colour_condition(expression: &str) -> bool {
    expression.split('&').all(condition_term)
}

fn condition_term(term: &str) -> bool {
    let term = term.trim();
    let term = term.strip_prefix('!').unwrap_or(term).trim();
    RELATIONS.contains(&term)
        || mark(term)
        || matches!(term, "true" | "gm" | "kind:player" | "kind:npc" | "kind:monster")
        || term
            .strip_prefix("own_nation:")
            .is_some_and(|nation| nation.parse::<u8>().is_ok())
}

/// HLP-020's `show_when` terms (`in_party` and `party_leader` since Q-1840; the gait and the party button terms
/// since Q-2057).
fn visible_when(term: &str) -> bool {
    matches!(
        term,
        "sitting"
            | "standing"
            | "helper_ready"
            | "helper_locked"
            | "in_party"
            | "party_leader"
            | "never"
            | "running"
            | "walking"
            | "party_invite_shown"
            | "party_button_shown"
    ) || term
        .strip_prefix("nation:")
        .is_some_and(|nation| nation.parse::<u8>().is_ok())
}

fn valid_argument(action: Action, arg: Option<&ActionArgument>) -> bool {
    use ActionArgument::{ConfirmWindow, Emote, Text};
    match (action, arg) {
        (Action::Emote, Some(Emote(_))) | (Action::ConfirmWindow, Some(ConfirmWindow(_))) => true,
        (Action::Print | Action::Command, Some(Text(id))) => ids::is_valid_string_id(id),
        (Action::Window | Action::WindowOpen | Action::WindowKeep, Some(Text(window))) => {
            ids::is_valid_symbol(window)
        }
        (Action::Server | Action::Social | Action::Companion, Some(Text(name))) => !name.is_empty(),
        (Action::Input, Some(Text(name))) => crate::engine::controls::action(name).is_some(),
        (Action::FreeFactor, Some(Text(name))) => matches!(name.as_str(), "move" | "turn" | "zoom"),
        (Action::GmTemplate, Some(Text(template))) => !template.is_empty(),
        (
            Action::Emote
            | Action::ConfirmWindow
            | Action::Print
            | Action::Command
            | Action::Window
            | Action::WindowOpen
            | Action::WindowKeep
            | Action::Server
            | Action::Input
            | Action::Social
            | Action::Companion
            | Action::FreeFactor
            | Action::GmTemplate,
            _,
        ) => false,
        (_, arg) => arg.is_none(),
    }
}

pub(super) fn validate(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    // TODO(engine #1): connect HUD-011, HUD-059, HUD-070, HUD-073, HUD-087 and HUD-170
    // to the npc_templates type, marker_class and title columns when its schema lands.
    let mut invalid = |key: &str, message: &str| {
        problems.push(Problem::key(FILE, key, ProblemKind::Invalid(message.into())));
    };
    for usage in COLOUR_RULE_USES {
        for (i, row) in usage.colours(profile).rules.iter().enumerate() {
            if !colour_condition(&row.when) {
                let key = usage.key().strip_prefix("hud.").unwrap_or(usage.key());
                invalid(&format!("{key}[{i}].when"), "invalid HUD colour condition");
            }
        }
    }
    for (i, rule) in plate_ranked(profile).iter().enumerate() {
        if !mark(rule) {
            invalid(&format!("plate.ranked[{i}]"), "unknown HUD mark");
        }
    }
    for (i, band) in target_level_colours(profile).iter().enumerate() {
        if band.min > band.max {
            invalid(
                &format!("target.level_colours[{i}]"),
                "minimum level difference exceeds maximum",
            );
        }
    }
    let channels = chat_channels(profile);
    let notices = notices(profile);
    let mut names = BTreeSet::new();
    for (i, row) in channels.iter().enumerate() {
        if !names.insert(row.name.as_str()) {
            invalid(&format!("chat.channels[{i}].name"), "duplicate channel name");
        }
        if row.requires.as_deref().is_some_and(|requires| !mark(requires)) {
            invalid(&format!("chat.channels[{i}].requires"), "unknown HUD mark");
        }
        if row.receive.iter().any(|kind| {
            !CHAT_PROTOCOL_CHANNELS.contains(&kind.as_str())
                && !matches!(kind.as_str(), "gm" | "system")
                && !notices.contains_key(kind)
        }) {
            invalid(
                &format!("chat.channels[{i}].receive"),
                "unknown protocol channel or notice kind",
            );
        }
    }
    for (i, tab) in chat_tabs(profile).iter().enumerate() {
        if tab
            .channels
            .iter()
            .any(|channel| !names.contains(channel.as_str()))
        {
            invalid(&format!("chat.tabs[{i}].channels"), "unknown chat channel");
        }
    }
    for (kind, notice) in notices {
        if notice
            .channel
            .as_deref()
            .is_some_and(|channel| !names.contains(channel))
        {
            invalid(&format!("notices.{kind}.channel"), "unknown chat channel");
        }
    }
    if matches!(
        profile.origin("hud.npc_shout.channel"),
        Some(crate::Origin::File(_))
    ) && !names.contains(super::npc_shout_channel(profile))
    {
        invalid("npc_shout.channel", "unknown chat channel");
    }

    for (i, row) in commands(profile).iter().enumerate() {
        if !valid_argument(row.action, row.arg.as_ref()) {
            invalid(
                &format!("cmd.list[{i}].arg"),
                "invalid or missing argument for this action",
            );
        }
    }
    for (i, row) in taskbar_buttons(profile).iter().enumerate() {
        let path = format!("taskbar.buttons[{i}]");
        if !valid_argument(row.action, row.arg.as_ref()) {
            invalid(
                &format!("{path}.arg"),
                "invalid or missing argument for this action",
            );
        }
        if row.confirm.is_some() && row.action != Action::Server {
            invalid(
                &format!("{path}.confirm"),
                "confirmation is available on server actions",
            );
        }
        if !row.show_when.iter().all(|term| visible_when(term)) {
            invalid(&format!("{path}.show_when"), "unknown button condition");
        }
    }
    validate_effects(profile, source, problems);
}

fn validate_effects(profile: &Profile, source: &dyn ProfileSource, problems: &mut Vec<Problem>) {
    if !source.is_complete() {
        return;
    }
    let effects = vitals_layers(profile)
        .iter()
        .enumerate()
        .filter_map(|(i, layer)| Some((format!("vitals.layers[{i}].effect"), layer.effect?)))
        .chain(
            exp_bonus_effects(profile)
                .iter()
                .enumerate()
                .map(|(i, row)| (format!("exp.bonus_effects[{i}].effect"), row.effect)),
        )
        .collect::<Vec<_>>();
    if effects.is_empty() {
        return;
    }
    let table = profile.tables().open_from(source, "effects");
    for (path, id) in effects {
        let message = match &table {
            Ok(table) if table.get(id).is_some() => continue,
            Ok(_) => format!("unknown effect {id}"),
            Err(error) => error.to_string(),
        };
        problems.push(Problem::key(FILE, &path, ProblemKind::Invalid(message)));
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        MANIFEST_ID, MemorySource, Profile,
        engine::{engine_tables, profile_schema},
    };

    fn load(buttons: &str) -> Result<Profile, String> {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='hud-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
            )
            .with(super::FILE, format!("taskbar.buttons=[{buttons}]"));
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
            .map_err(|error| error.to_string())
    }

    // HLP-020 (Q-1840): `in_party` and `party_leader` are task-bar button conditions, alone or with other terms; an
    // unknown term is still refused.
    #[test]
    fn hlp_020_show_when_accepts_the_party_terms() {
        for show_when in [
            "['party_leader']",
            "['in_party']",
            "'party_leader'",
            "['in_party','standing','nation:1']",
        ] {
            let loaded = load(&format!(
                "{{control='btn_00',action='none',show_when={show_when}}}"
            ));
            assert!(loaded.is_ok(), "{show_when}: {:?}", loaded.err());
        }
        let unknown = load("{control='btn_00',action='none',show_when=['party_member']}").unwrap_err();
        assert!(unknown.contains("unknown button condition"), "{unknown}");
    }

    // HLP-020 (Q-2057): the gait terms and the party button terms are task-bar button conditions.
    #[test]
    fn hlp_020_show_when_accepts_the_gait_and_party_button_terms() {
        for term in ["running", "walking", "party_invite_shown", "party_button_shown"] {
            let loaded = load(&format!(
                "{{control='btn_00',action='none',show_when=['{term}','standing']}}"
            ));
            assert!(loaded.is_ok(), "{term}: {:?}", loaded.err());
        }
        let unknown = load("{control='btn_00',action='none',show_when='party_disband_shown'}").unwrap_err();
        assert!(unknown.contains("unknown button condition"), "{unknown}");
    }

    // HUD-118 (Q-2057): `input` takes the name of an INP-030 action, in the task bar and the command list; a missing,
    // unknown or malformed name is refused when the profile loads.
    #[test]
    fn hud_118_input_names_an_inp_030_action() {
        for arg in [
            "auto_attack",
            "next_view",
            "window:inventory",
            "hotkey:3",
            "hud.minimap",
        ] {
            let loaded = load(&format!("{{control='btn_00',action='input',arg='{arg}'}}"));
            assert!(loaded.is_ok(), "{arg}: {:?}", loaded.err());
        }
        assert!(load_hud("cmd.list=[{word='fx.attack',action='input',arg='auto_attack'}]").is_ok());
        for arg in [",arg='attack_now'", ",arg='hotkey:99'", ",arg=7", ""] {
            let error = load(&format!("{{control='btn_00',action='input'{arg}}}")).unwrap_err();
            assert!(error.contains("invalid or missing argument"), "{arg}: {error}");
        }
        let error = load_hud("cmd.list=[{word='fx.attack',action='input',arg='attack_now'}]").unwrap_err();
        assert!(error.contains("invalid or missing argument"), "{error}");
    }

    fn load_hud(values: &str) -> Result<Profile, String> {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='hud-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
            )
            .with(super::FILE, values);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
            .map_err(|error| error.to_string())
    }

    // HUD-108 (Q-1886, Q-2018, Q-2282): the follow rules of both windows read in order, `offset`, `keep_height`,
    // `left` and `right` default to 0, false, false and false, "none" is an edge, and an edge other than "top",
    // "bottom" or "none" is refused like every other enumerated value.
    #[test]
    fn hud_108_follow_rules_read_in_order_and_refuse_an_unknown_edge() {
        use super::{FollowEdge, FollowRule, chat_follow, info_follow};

        let profile = load_hud(
            "chat.follow=[{control='a',to='b',edge='bottom',offset=-3,keep_height=true},{control='c',to='a',edge='top'},\
             {control='f',to='g',edge='none',right=true}]\n\
             info.follow=[{control='d',to='e',edge='top',offset=2,left=true}]",
        )
        .unwrap();
        assert_eq!(
            chat_follow(&profile),
            [
                FollowRule {
                    control: "a".into(),
                    to: "b".into(),
                    edge: FollowEdge::Bottom,
                    offset: -3,
                    keep_height: true,
                    left: false,
                    right: false,
                },
                FollowRule {
                    control: "c".into(),
                    to: "a".into(),
                    edge: FollowEdge::Top,
                    offset: 0,
                    keep_height: false,
                    left: false,
                    right: false,
                },
                FollowRule {
                    control: "f".into(),
                    to: "g".into(),
                    edge: FollowEdge::None,
                    offset: 0,
                    keep_height: false,
                    left: false,
                    right: true,
                },
            ]
        );
        assert_eq!(info_follow(&profile).len(), 1);
        assert!(info_follow(&profile)[0].offset == 2 && !info_follow(&profile)[0].keep_height);
        assert!(info_follow(&profile)[0].left && !info_follow(&profile)[0].right);
        assert!(chat_follow(&load_hud("").unwrap()).is_empty());
        let refused = load_hud("chat.follow=[{control='a',to='b',edge='left'}]").unwrap_err();
        assert!(refused.contains("chat.follow"), "{refused}");
    }
}
