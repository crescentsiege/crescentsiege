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

/// HUD-052A (Q-2433): what the target bar shows a frame for.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Monster,
    Npc,
    Player,
    Object,
}

/// HUD-052A (Q-2433): `hud.target.frame`, the frames of the target bar; the numbers index `frames` from 0.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TargetFrame {
    pub frames: Vec<String>,
    pub object: u8,
    pub npc: u8,
    pub monster: u8,
    pub unranked: u8,
    pub king: Option<u8>,
    #[serde(default)]
    pub players: Vec<TargetPlayerFrame>,
    #[serde(default)]
    pub plain_zones: Vec<u16>,
    pub mark: Option<String>,
    /// HUD-052A (Q-2518): the nation textures drawn in the mark area for a player without a rank mark and for a king.
    #[serde(default)]
    pub nation_marks: Vec<TargetNationMark>,
    #[serde(default)]
    pub bars: Vec<TargetFrameBar>,
    pub cover: Option<String>,
    #[serde(default)]
    pub cover_for: Vec<TargetKind>,
}

/// HUD-052A (Q-2433): the frame of a player whose rank mark is one of `marks`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TargetPlayerFrame {
    pub marks: Vec<u16>,
    pub frame: u8,
}

/// HUD-052A (Q-2518): the texture of nation `nation` in the mark area.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TargetNationMark {
    pub nation: u8,
    pub texture: String,
}

/// HUD-052A (Q-2433): the progress control that takes the target's hp for the frames and kinds named (empty: all).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TargetFrameBar {
    #[serde(default)]
    pub frames: Vec<u8>,
    #[serde(default, rename = "for")]
    pub kinds: Vec<TargetKind>,
    pub bar: String,
}

impl TargetFrame {
    /// The bar row for `frame` and `kind`: the first whose lists hold them (an empty list holds all).
    #[must_use]
    pub fn bar(&self, frame: u8, kind: TargetKind) -> Option<&TargetFrameBar> {
        self.bars.iter().find(|row| {
            (row.frames.is_empty() || row.frames.contains(&frame))
                && (row.kinds.is_empty() || row.kinds.contains(&kind))
        })
    }

    /// HUD-052A (Q-2518): the texture `nation_marks` gives nation `nation`; the first row naming it.
    #[must_use]
    pub fn nation_mark(&self, nation: u8) -> Option<&str> {
        self.nation_marks
            .iter()
            .find(|row| row.nation == nation)
            .map(|row| row.texture.as_str())
    }

    /// The frame of a player: `object` in a plain zone, `king` for a king, else the first `players` row holding the
    /// rank mark, else `unranked`.
    #[must_use]
    pub fn player(&self, zone: Option<u16>, king: bool, mark: u16) -> u8 {
        if zone.is_some_and(|zone| self.plain_zones.contains(&zone)) {
            return self.object;
        }
        if king && let Some(frame) = self.king {
            return frame;
        }
        self.players
            .iter()
            .find(|row| mark != 0 && row.marks.contains(&mark))
            .map_or(self.unranked, |row| row.frame)
    }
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
    /// HUD-031A (Q-2400): a task-bar button that enters the state `arg` names, or goes back when it holds.
    TaskbarState,
    /// HUD-031A (Q-2400): a task-bar button that shows or hides the control `arg` names.
    TaskbarControl,
}

/// The edge of a HUD-031A rule's `to` (Q-2400): `centre` is the middle, for x.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleEdge {
    Left,
    Right,
    Top,
    Bottom,
    Centre,
}

impl RuleEdge {
    /// Whether the edge is an x position (`left`, `right`, `centre`).
    pub const fn horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right | Self::Centre)
    }
}

/// One edge of a HUD-031A rule (Q-2400): `to`'s `edge` plus `offset` px. `to` is a control path of the task bar or
/// [`VIEWPORT`].
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct RulePlace {
    pub to: String,
    pub edge: RuleEdge,
    #[serde(default)]
    pub offset: i32,
}

/// A HUD-031A rule's `to` that names the viewport instead of a control.
pub const VIEWPORT: &str = "viewport";

/// HUD-031A (Q-2400): places `control`, a control path in the task bar, by the edges given.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TaskbarRule {
    pub control: String,
    pub left: Option<RulePlace>,
    pub right: Option<RulePlace>,
    pub top: Option<RulePlace>,
    pub bottom: Option<RulePlace>,
    pub centre: Option<RulePlace>,
}

/// HUD-031A (Q-2400): what the task bar shows in a state, and the controls a click does nothing on in it.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TaskbarStateRow {
    pub name: String,
    #[serde(default)]
    pub show: Vec<String>,
    #[serde(default)]
    pub inert: Vec<String>,
}

/// HUD-109 (Q-2401): the information lines made from the strings listed.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct InfoGroup {
    pub name: String,
    pub strings: Vec<String>,
}

/// HUD-109 (Q-2401): an information box tab and the groups it shows (`groups` empty: all lines).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct InfoTab {
    pub button: String,
    #[serde(default)]
    pub groups: Vec<String>,
}

/// HUD-109 (Q-2401): the group of every information line no listed group takes.
pub const SYSTEM_GROUP: &str = "system";

fn rule_place() -> V {
    record(
        &[
            ("to", control()),
            (
                "edge",
                V::enumeration(&["left", "right", "top", "bottom", "centre"]),
            ),
        ],
        &[("offset", V::int(-U16, U16))],
    )
}

fn rule_list() -> V {
    array(
        record(
            &[("control", control())],
            &[
                ("left", rule_place()),
                ("right", rule_place()),
                ("top", rule_place()),
                ("bottom", rule_place()),
                ("centre", rule_place()),
            ],
        ),
        64,
    )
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
    /// HUD-108 (Q-2406): px added to `to`'s right edge with `right`.
    #[serde(default)]
    pub right_offset: i32,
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
                ("right_offset", V::int(-U16, U16)),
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

/// HUD-033's task-bar actions: [`actions`]`(true)` and HUD-031A's `taskbar_state` and `taskbar_control` (Q-2400),
/// which other button tables do not take.
fn taskbar_actions() -> V {
    V::enumeration(
        &[
            CHAT_ACTIONS,
            &["command", "confirm_window", "taskbar_state", "taskbar_control"],
        ]
        .concat(),
    )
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
    target_frame: Option<TargetFrame>, "hud.target.frame", crate::engine::profile_fields::optional(record(&[
        ("frames", V::list(control(), 1, 32)), ("object", uint8()), ("npc", uint8()), ("monster", uint8()),
        ("unranked", uint8()),
    ], &[
        ("king", uint8()),
        ("players", array(record(&[("marks", V::list(uint16(), 1, MAX_LIST)), ("frame", uint8())], &[]), 16)),
        ("plain_zones", array(uint16(), 256)), ("mark", control()),
        ("nation_marks", array(record(&[("nation", uint8()), ("texture", V::AssetId)], &[]), 8)),
        ("bars", array(record(&[("bar", control())], &[
            ("frames", array(uint8(), 32)), ("for", array(V::enumeration(TARGET_KINDS), 4)),
        ]), 16)),
        ("cover", control()), ("cover_for", array(V::enumeration(TARGET_KINDS), 4)),
    ])), P::Unset, "Target bar frames and bars by what is selected (HUD-052A).";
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
    info_groups: Vec<InfoGroup>, "hud.info.groups", array(record(&[
        ("name", symbol(64)), ("strings", array(V::StringId, MAX_LIST)),
    ], &[]), MAX_LIST), empty(), "Information line groups by the string a line is made from.";
    info_tabs: Vec<InfoTab>, "hud.info.tabs", array(record(&[("button", control())], &[
        ("groups", array(symbol(64), MAX_LIST)),
    ]), 8), empty(), "Information box tabs and the line groups they show.";
    taskbar_rules: Vec<TaskbarRule>, "hud.taskbar.rules", rule_list(), empty(), "Ordered task bar placement rules that replace the stretching.";
    taskbar_states: Vec<TaskbarStateRow>, "hud.taskbar.states", array(record(&[("name", symbol(64))], &[
        ("show", array(control(), MAX_LIST)), ("inert", array(control(), MAX_LIST)),
    ]), 8), empty(), "Task bar states, the controls each shows and those inert in it.";
    taskbar_exp_bars: Vec<String>, "hud.taskbar.exp_bars", array(control(), MAX_LIST), strings(&["progress_exp"]), "Task bar experience bars kept up to date.";
    taskbar_exp_texts: Vec<String>, "hud.taskbar.exp_texts", array(control(), MAX_LIST), strings(&["str_exp"]), "Task bar experience texts kept up to date.";
    taskbar_hit: Vec<String>, "hud.taskbar.hit", array(control(), MAX_LIST), empty(), "Task bar controls whose shown rectangles take the mouse.";
    taskbar_notices: Vec<String>, "hud.taskbar.notices", array(control(), 8), strings(&["str_usernotice"]), "Task bar regions the ticker runs in, the first shown one used.";
    commands: Vec<Command>, "hud.cmd.list", array(record(&[("word", V::StringId), ("action", actions(false))], &[
        ("arg", argument(false)), ("listed", V::Bool), ("category", V::int(0, 15)), ("tooltip", V::StringId),
        ("gm_level", uint8()), ("standing_only", V::Bool),
        ("prompt", V::enumeration(&["never", "always", "unless_player_target"])),
    ]), 256), empty(), "Localized command words and their actions.";
    taskbar_buttons: Vec<TaskbarButton>, "hud.taskbar.buttons", array(record(&[
        ("control", control()), ("action", taskbar_actions()),
    ], &[
        ("arg", argument(true)), ("delay", V::float(0.0, 3600.0)),
        ("show_when", V::OneOf(vec![V::string(64), array(V::string(64), 16)])),
        ("off_zones", array(uint16(), 16)), ("confirm", V::StringId),
    ]), 32), empty(), "Task bar controls, actions and visibility conditions.";
    chat_buttons: Vec<TaskbarButton>, "hud.chat.buttons", array(record(&[
        ("control", control()), ("action", taskbar_actions()),
    ], &[
        ("arg", argument(true)),
        ("show_when", V::OneOf(vec![V::string(64), array(V::string(64), 16)])),
    ]), 16), empty(), "Further chat window buttons, with the task bar's actions and visibility conditions.";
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

/// HUD-011's marks that rules (HUD-012), `hud.plate.ranked` and a chat channel's `requires` (HUD-100) may name:
/// specs/2F's (CSC-010), specs/2G's (WKC-031, WKC-065 and WKC-060's `hostile`) and specs/2E's (NQP-068). With
/// [`HUD_NUMBERED_MARKS`] it is the one list the profile check and the client take the mark names from (Q-2483).
pub const HUD_MARKS: &[&str] = &[
    "friend",
    "blocked",
    "own_clan",
    "allied_clan",
    "clan_battle_opponent",
    "clan_war",
    "reported",
    "event",
    "hostile",
    "party",
    "in_party",
    "party_leader",
    "recruiting",
];

/// HUD-011's numbered marks, written `<prefix>:<n>` with n a u16: `clan_duty:<n>` (CSC-010) and `title:<n>`
/// (WKC-031).
pub const HUD_NUMBERED_MARKS: &[&str] = &["clan_duty", "title"];

/// Whether `term` is a mark of HUD-011: a name of [`HUD_MARKS`], or a prefix of [`HUD_NUMBERED_MARKS`] with a u16.
pub fn hud_mark(term: &str) -> bool {
    HUD_MARKS.contains(&term)
        || term.split_once(':').is_some_and(|(prefix, suffix)| {
            HUD_NUMBERED_MARKS.contains(&prefix) && suffix.parse::<u16>().is_ok()
        })
}

/// HLP-020's states, the terms of a button's `show_when` (`in_party` and `party_leader` since Q-1840; the gait and
/// the party button terms since Q-2057), besides `nation:<n>` with n a u8. The profile check and the client take
/// their names from this list (Q-2483).
pub const SHOW_WHEN_STATES: &[&str] = &[
    "sitting",
    "standing",
    "helper_ready",
    "helper_locked",
    "in_party",
    "party_leader",
    "never",
    "running",
    "walking",
    "party_invite_shown",
    "party_button_shown",
];

/// Whether `term` is a state of HLP-020: a name of [`SHOW_WHEN_STATES`] or `nation:<n>`.
pub fn show_when_state(term: &str) -> bool {
    SHOW_WHEN_STATES.contains(&term)
        || term
            .strip_prefix("nation:")
            .is_some_and(|nation| nation.parse::<u8>().is_ok())
}

/// Whether `term` may be a chat channel's `requires` (HUD-100, Q-2483): a mark of HUD-011 or a state of HLP-020.
pub fn channel_requirement(term: &str) -> bool {
    hud_mark(term) || show_when_state(term)
}

pub(crate) fn colour_condition(expression: &str) -> bool {
    expression.split('&').all(condition_term)
}

fn condition_term(term: &str) -> bool {
    let term = term.trim();
    let term = term.strip_prefix('!').unwrap_or(term).trim();
    RELATIONS.contains(&term)
        || hud_mark(term)
        || matches!(term, "true" | "gm" | "kind:player" | "kind:npc" | "kind:monster")
        || term
            .strip_prefix("own_nation:")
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
        (Action::TaskbarState, Some(Text(name))) => ids::is_valid_symbol(name),
        (Action::TaskbarControl, Some(Text(path))) => control_path(path),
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
            | Action::GmTemplate
            | Action::TaskbarState
            | Action::TaskbarControl,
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
        if !hud_mark(rule) {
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
        if row
            .requires
            .as_deref()
            .is_some_and(|requires| !channel_requirement(requires))
        {
            invalid(
                &format!("chat.channels[{i}].requires"),
                "unknown HUD mark or state",
            );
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
        if !row.show_when.iter().all(|term| show_when_state(term)) {
            invalid(&format!("{path}.show_when"), "unknown button condition");
        }
    }
    // HUD-108A (Q-2405): the chat window's buttons follow the task bar's rules.
    for (i, row) in chat_buttons(profile).iter().enumerate() {
        let path = format!("chat.buttons[{i}]");
        if !valid_argument(row.action, row.arg.as_ref()) {
            invalid(
                &format!("{path}.arg"),
                "invalid or missing argument for this action",
            );
        }
        if !row.show_when.iter().all(|term| show_when_state(term)) {
            invalid(&format!("{path}.show_when"), "unknown button condition");
        }
    }
    validate_taskbar(profile, &mut invalid);
    validate_info_tabs(profile, &mut invalid);
    validate_target_frame(profile, &mut invalid);
    validate_effects(profile, source, problems);
}

/// HUD-052A (Q-2433): the kinds `bars.for` and `cover_for` name.
const TARGET_KINDS: &[&str] = &["monster", "npc", "player", "object"];

/// HUD-052A (Q-2433): every frame number indexes `frames`, the frames are distinct control paths, and the mark, the
/// cover and each bar are control paths.
fn validate_target_frame(profile: &Profile, invalid: &mut impl FnMut(&str, &str)) {
    let Some(frame) = target_frame(profile) else {
        return;
    };
    let key = "target.frame";
    let count = frame.frames.len();
    let mut seen = BTreeSet::new();
    for (i, control) in frame.frames.iter().enumerate() {
        if !control_path(control) || !seen.insert(control.as_str()) {
            invalid(&format!("{key}.frames[{i}]"), "invalid or repeated control path");
        }
    }
    let mut numbers = vec![
        ("object".to_owned(), frame.object),
        ("npc".to_owned(), frame.npc),
        ("monster".to_owned(), frame.monster),
        ("unranked".to_owned(), frame.unranked),
    ];
    numbers.extend(frame.king.map(|king| ("king".to_owned(), king)));
    for (i, row) in frame.players.iter().enumerate() {
        numbers.push((format!("players[{i}].frame"), row.frame));
    }
    for (i, row) in frame.bars.iter().enumerate() {
        for (j, number) in row.frames.iter().enumerate() {
            numbers.push((format!("bars[{i}].frames[{j}]"), *number));
        }
        if !control_path(&row.bar) {
            invalid(&format!("{key}.bars[{i}].bar"), "invalid control path");
        }
    }
    for (path, number) in numbers {
        if usize::from(number) >= count {
            invalid(&format!("{key}.{path}"), "no such frame");
        }
    }
    for (name, control) in [("mark", &frame.mark), ("cover", &frame.cover)] {
        if control.as_deref().is_some_and(|path| !control_path(path)) {
            invalid(&format!("{key}.{name}"), "invalid control path");
        }
    }
}

/// A non-empty control path (HUD-031A, HUD-109).
fn control_path(path: &str) -> bool {
    !path.is_empty() && super::valid_control_path(path)
}

/// HUD-031A (Q-2400): the rules' paths and edges, the states' names and paths, the experience and mouse controls,
/// and the state a `taskbar_state` button names.
fn validate_taskbar(profile: &Profile, invalid: &mut impl FnMut(&str, &str)) {
    for (i, rule) in taskbar_rules(profile).iter().enumerate() {
        if !control_path(&rule.control) {
            invalid(&format!("taskbar.rules[{i}].control"), "invalid control path");
        }
        if rule.centre.is_some() && (rule.left.is_some() || rule.right.is_some()) {
            invalid(
                &format!("taskbar.rules[{i}].centre"),
                "centre cannot be given with left or right",
            );
        }
        for (field, place, horizontal) in [
            ("left", &rule.left, true),
            ("right", &rule.right, true),
            ("centre", &rule.centre, true),
            ("top", &rule.top, false),
            ("bottom", &rule.bottom, false),
        ] {
            let Some(place) = place else { continue };
            if place.to != VIEWPORT && !control_path(&place.to) {
                invalid(&format!("taskbar.rules[{i}].{field}.to"), "invalid control path");
            }
            if place.edge.horizontal() != horizontal {
                invalid(
                    &format!("taskbar.rules[{i}].{field}.edge"),
                    if horizontal {
                        "expected left, right or centre"
                    } else {
                        "expected top or bottom"
                    },
                );
            }
        }
    }
    let states = taskbar_states(profile);
    let mut names = BTreeSet::new();
    for (i, state) in states.iter().enumerate() {
        if !names.insert(state.name.as_str()) {
            invalid(&format!("taskbar.states[{i}].name"), "duplicate state name");
        }
        for (field, paths) in [("show", &state.show), ("inert", &state.inert)] {
            if !paths.iter().all(|path| control_path(path)) {
                invalid(&format!("taskbar.states[{i}].{field}"), "invalid control path");
            }
        }
    }
    for (key, paths) in [
        ("taskbar.exp_bars", taskbar_exp_bars(profile)),
        ("taskbar.exp_texts", taskbar_exp_texts(profile)),
        ("taskbar.hit", taskbar_hit(profile)),
        ("taskbar.notices", taskbar_notices(profile)),
    ] {
        if !paths.iter().all(|path| control_path(path)) {
            invalid(key, "invalid control path");
        }
    }
    for (key, rows) in [
        ("taskbar.buttons", taskbar_buttons(profile)),
        ("chat.buttons", chat_buttons(profile)),
    ] {
        for (i, row) in rows.iter().enumerate() {
            if let (Action::TaskbarState, Some(ActionArgument::Text(name))) = (row.action, &row.arg)
                && !names.contains(name.as_str())
            {
                invalid(&format!("{key}[{i}].arg"), "unknown task bar state");
            }
        }
    }
}

/// HUD-109 (Q-2401): group names are unique and a tab names listed groups or `system`.
fn validate_info_tabs(profile: &Profile, invalid: &mut impl FnMut(&str, &str)) {
    let mut names = BTreeSet::from([SYSTEM_GROUP]);
    let groups = info_groups(profile);
    for (i, group) in groups.iter().enumerate() {
        if group.name != SYSTEM_GROUP && !names.insert(group.name.as_str()) {
            invalid(&format!("info.groups[{i}].name"), "duplicate group name");
        }
    }
    if groups.iter().filter(|group| group.name == SYSTEM_GROUP).count() > 1 {
        invalid("info.groups", "duplicate group name");
    }
    for (i, tab) in info_tabs(profile).iter().enumerate() {
        if !control_path(&tab.button) {
            invalid(&format!("info.tabs[{i}].button"), "invalid control path");
        }
        if tab.groups.iter().any(|group| !names.contains(group.as_str())) {
            invalid(&format!("info.tabs[{i}].groups"), "unknown information group");
        }
    }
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

    // HUD-100 (Q-2483): a chat channel's `requires` takes any mark of HUD-011, from the shared list, or a state of
    // HLP-020; anything else, a negated or a combined term is refused.
    #[test]
    fn hud_100_q_2483_requires_takes_every_mark_and_every_button_state() {
        let channel = |requires: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='hud-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
                )
                .with(
                    super::FILE,
                    format!("chat.channels=[{{name='clan',send='clan',requires='{requires}'}}]"),
                );
            Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
                .map_err(|error| error.to_string())
        };
        let numbered = super::HUD_NUMBERED_MARKS.iter().flat_map(|prefix| {
            [
                format!("{prefix}:0"),
                format!("{prefix}:100"),
                format!("{prefix}:65535"),
            ]
        });
        let accepted = super::HUD_MARKS
            .iter()
            .chain(super::SHOW_WHEN_STATES)
            .map(|term| (*term).to_owned())
            .chain(numbered)
            .chain(["nation:2".to_owned()]);
        for term in accepted {
            assert!(super::channel_requirement(&term), "{term}");
            let loaded = channel(&term);
            assert!(loaded.is_ok(), "{term}: {:?}", loaded.err());
        }
        for term in [
            "clan",
            "in_clan",
            "!own_clan",
            "own_clan&party",
            "clan_duty:x",
            "clan_duty:65536",
            "title:",
            "nation:256",
            "gm",
            "me:in_party",
        ] {
            assert!(!super::channel_requirement(term), "{term}");
            let error = channel(term).unwrap_err();
            assert!(
                error.contains("chat.channels[0].requires") && error.contains("unknown HUD mark or state"),
                "{term}: {error}"
            );
        }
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
             {control='f',to='g',edge='none',right=true,right_offset=-25}]\n\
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
                    right_offset: 0,
                },
                FollowRule {
                    control: "c".into(),
                    to: "a".into(),
                    edge: FollowEdge::Top,
                    offset: 0,
                    keep_height: false,
                    left: false,
                    right: false,
                    right_offset: 0,
                },
                FollowRule {
                    control: "f".into(),
                    to: "g".into(),
                    edge: FollowEdge::None,
                    offset: 0,
                    keep_height: false,
                    left: false,
                    right: true,
                    right_offset: -25,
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

    // HUD-031A (Q-2400): with no settings the task bar keeps today's behaviour (no rules, states or hit controls,
    // the experience controls by their names); rules, states and the two button actions read in order, and a bad
    // edge, an unknown state, a centre beside left and the new actions outside the task bar are refused.
    #[test]
    fn hud_031a_q2400_task_bar_parts_read_with_defaults_and_refuse_bad_rows() {
        use super::{
            Action, ActionArgument, RuleEdge, RulePlace, VIEWPORT, taskbar_buttons, taskbar_exp_bars,
            taskbar_exp_texts, taskbar_hit, taskbar_rules, taskbar_states,
        };

        let plain = load_hud("").unwrap();
        assert!(taskbar_rules(&plain).is_empty() && taskbar_states(&plain).is_empty());
        assert!(taskbar_hit(&plain).is_empty());
        assert_eq!(taskbar_exp_bars(&plain), ["progress_exp"]);
        assert_eq!(taskbar_exp_texts(&plain), ["str_exp"]);

        let profile = load_hud(
            "taskbar.rules=[{control='bar',right={to='viewport',edge='right'}},\
             {control='bar/fill',left={to='bar',edge='left',offset=31},right={to='bar',edge='right',offset=-22}},\
             {control='badge',centre={to='viewport',edge='centre'},bottom={to='bar',edge='top'}}]\n\
             taskbar.states=[{name='short',show=['bar']},{name='folded',show=['badge'],inert=['btn_menu']}]\n\
             taskbar.buttons=[{control='btn_menu',action='taskbar_state',arg='folded'},\
             {control='btn_panel',action='taskbar_control',arg='panel'}]\n\
             taskbar.hit=['bar','badge']",
        )
        .unwrap();
        let rules = taskbar_rules(&profile);
        assert_eq!(rules.len(), 3);
        assert_eq!(
            rules[0].right,
            Some(RulePlace {
                to: VIEWPORT.into(),
                edge: RuleEdge::Right,
                offset: 0,
            })
        );
        assert_eq!(rules[1].left.as_ref().map(|place| place.offset), Some(31));
        assert_eq!(
            rules[2].centre.as_ref().map(|place| place.edge),
            Some(RuleEdge::Centre)
        );
        assert!(rules[2].left.is_none() && rules[2].top.is_none());
        let states = taskbar_states(&profile);
        assert_eq!(states[1].name, "folded");
        assert_eq!(states[1].inert, ["btn_menu"]);
        assert!(states[0].inert.is_empty());
        let buttons = taskbar_buttons(&profile);
        assert_eq!(buttons[0].action, Action::TaskbarState);
        assert_eq!(buttons[1].action, Action::TaskbarControl);
        assert_eq!(buttons[1].arg, Some(ActionArgument::Text("panel".into())));
        assert_eq!(taskbar_hit(&profile), ["bar", "badge"]);

        for (values, expected) in [
            (
                "taskbar.rules=[{control='bar',left={to='viewport',edge='top'}}]",
                "expected left, right or centre",
            ),
            (
                "taskbar.rules=[{control='bar',top={to='viewport',edge='centre'}}]",
                "expected top or bottom",
            ),
            (
                "taskbar.rules=[{control='bar',left={to='viewport',edge='left'},centre={to='viewport',edge='centre'}}]",
                "centre cannot be given",
            ),
            (
                "taskbar.rules=[{control='',left={to='viewport',edge='left'}}]",
                "invalid control path",
            ),
            ("taskbar.states=[{name='a'},{name='a'}]", "duplicate state name"),
            (
                "taskbar.states=[{name='a'}]\ntaskbar.buttons=[{control='b',action='taskbar_state',arg='z'}]",
                "unknown task bar state",
            ),
            (
                "taskbar.buttons=[{control='b',action='taskbar_control'}]",
                "invalid or missing argument",
            ),
            (
                "cmd.list=[{word='fx.attack',action='taskbar_state',arg='a'}]",
                "cmd.list",
            ),
        ] {
            let error = load_hud(values).unwrap_err();
            assert!(error.contains(expected), "{values}: {error}");
        }
    }

    // HUD-109 (Q-2401): no information groups or tabs by default; groups and tabs read in order, a tab may name
    // `system`, and an unknown or duplicate group is refused.
    #[test]
    fn hud_109_q2401_information_groups_and_tabs_read_and_refuse_unknown_groups() {
        use super::{info_groups, info_tabs};

        let plain = load_hud("").unwrap();
        assert!(info_groups(&plain).is_empty() && info_tabs(&plain).is_empty());
        let profile = load_hud(
            "info.groups=[{name='state',strings=['hud.vitals.hp_lost']},{name='item',strings=['fx.coins']}]\n\
             info.tabs=[{button='btn_all'},{button='btn_state',groups=['state']},{button='btn_system',groups=['system']}]",
        )
        .unwrap();
        assert_eq!(info_groups(&profile)[0].strings, ["hud.vitals.hp_lost"]);
        let tabs = info_tabs(&profile);
        assert!(tabs[0].groups.is_empty());
        assert_eq!(tabs[2].groups, ["system"]);
        for (values, expected) in [
            (
                "info.tabs=[{button='a',groups=['nowhere']}]",
                "unknown information group",
            ),
            (
                "info.groups=[{name='a',strings=[]},{name='a',strings=[]}]",
                "duplicate group name",
            ),
        ] {
            let error = load_hud(values).unwrap_err();
            assert!(error.contains(expected), "{values}: {error}");
        }
    }

    // HUD-108A (Q-2405) and HUD-035 (Q-2407): the chat window has no further buttons and the ticker one region,
    // `str_usernotice`, by default; chat buttons take the task bar's actions, `none` among them, with the same
    // argument and condition checks, and a state they name must be listed.
    #[test]
    fn hud_108a_q2405_chat_buttons_and_hud_035_q2407_ticker_regions_read_and_refuse_bad_rows() {
        use super::{Action, ActionArgument, chat_buttons, taskbar_notices};

        let plain = load_hud("").unwrap();
        assert!(chat_buttons(&plain).is_empty());
        assert_eq!(taskbar_notices(&plain), ["str_usernotice"]);
        let profile = load_hud(
            "chat.buttons=[{control='btn_chatroom',action='social',arg='room_create'},{control='btn_Color',action='none'},\
             {control='btn_party',action='window',arg='party',show_when=['in_party']}]\n\
             taskbar.notices=['base_state00/str_usernotice','base_state01/str_usernotice']",
        )
        .unwrap();
        let buttons = chat_buttons(&profile);
        assert_eq!(buttons.len(), 3);
        assert_eq!(buttons[0].arg, Some(ActionArgument::Text("room_create".into())));
        assert_eq!(buttons[1].action, Action::None);
        assert_eq!(buttons[2].show_when, ["in_party"]);
        assert_eq!(
            taskbar_notices(&profile),
            ["base_state00/str_usernotice", "base_state01/str_usernotice"]
        );
        for (values, expected) in [
            (
                "chat.buttons=[{control='b',action='window'}]",
                "invalid or missing argument",
            ),
            (
                "chat.buttons=[{control='b',action='posture',show_when='flying'}]",
                "unknown button condition",
            ),
            (
                "chat.buttons=[{control='b',action='taskbar_state',arg='a'}]",
                "unknown task bar state",
            ),
            (
                "chat.buttons=[{control='b',action='window',arg='status',delay=1.0}]",
                "chat.buttons",
            ),
            ("taskbar.notices=['']", "taskbar.notices"),
        ] {
            let error = load_hud(values).unwrap_err();
            assert!(error.contains(expected), "{values}: {error}");
        }
    }

    // UIS-035A (Q-2408): no window binds a list to rows by default; rows read in order, an empty button, group or
    // `select` is none, and a list binding the window does not have, an empty label, no rows or more than 32 are
    // refused. Q-2482: a row's marks read by state, each inside its group, at most 8.
    #[test]
    fn uis_035a_q2408_row_lists_read_with_defaults_and_refuse_bad_rows() {
        use super::super::{ListRow, list_rows};

        let plain = load_hud("").unwrap();
        assert_eq!(list_rows(&plain, "resurrection", "List_item"), None);
        assert_eq!(list_rows(&plain, "warp_list", "list_warps"), None);
        let profile = load_hud(
            "windows.resurrection.rows.List_item={rows=[{label='group_0/text_msg',button='group_0/btn',group='group_0'},\
             {label='group_1/text_msg',button=''}],select=''}\n\
             windows.warp_list.rows.list_warps={rows=[{label='str_warp0'},{label='str_warp1'}],select='img_select'}",
        )
        .unwrap();
        let rows = list_rows(&profile, "resurrection", "List_item").unwrap();
        assert_eq!(
            rows.rows,
            [
                ListRow {
                    label: "group_0/text_msg".into(),
                    button: Some("group_0/btn".into()),
                    group: Some("group_0".into()),
                    marks: Default::default(),
                },
                ListRow {
                    label: "group_1/text_msg".into(),
                    button: None,
                    group: None,
                    marks: Default::default(),
                },
            ]
        );
        assert_eq!(rows.select, None);
        let warps = list_rows(&profile, "warp_list", "list_warps").unwrap();
        assert_eq!(warps.rows.len(), 2);
        assert_eq!(warps.select.as_deref(), Some("img_select"));
        assert_eq!(list_rows(&profile, "warp_list", "List_item"), None);
        // Every window's list binding takes rows (the social windows' too); the friends lists are shown in them.
        let friends = load_hud(
            "windows.friends.rows.List_Friends={rows=[{label='row_0/name',button='row_0/btn'}],select='img_mark'}\n\
             windows.friends.rows.List_Blocked={rows=[{label='blocked_0'}]}",
        )
        .unwrap();
        assert_eq!(
            list_rows(&friends, "friends", "List_Friends").unwrap().rows.len(),
            1
        );
        assert_eq!(
            list_rows(&friends, "friends", "List_Blocked").unwrap().select,
            None
        );
        // Q-2482: a row's marks read by state; an empty path is no mark; without marks a row has none.
        let marked = load_hud(
            "windows.friends.rows.List_Friends={rows=[{label='row_0/name',group='row_0',\
             marks={online='row_0/icon_on',party='ROW_0/icon_party',offline=''}},{label='row_1/name'}]}",
        )
        .unwrap();
        let marked = list_rows(&marked, "friends", "List_Friends").unwrap();
        assert_eq!(
            marked.rows[0].marks,
            [("online", "row_0/icon_on"), ("party", "ROW_0/icon_party")]
                .map(|(state, path)| (state.to_owned(), path.to_owned()))
                .into()
        );
        assert!(marked.rows[1].marks.is_empty());
        let lists = crate::engine::ui_bindings::list_bindings();
        assert!(lists["friends"].contains("List_Friends") && lists["mail_address"].contains("list_address"));
        assert!(!lists.contains_key("hp_bar"), "{lists:?}");
        let many = (0..33)
            .map(|i| format!("{{label='row_{i}'}}"))
            .collect::<Vec<_>>()
            .join(",");
        for (values, expected) in [
            (
                "windows.resurrection.rows.list_warps={rows=[{label='a'}]}",
                "not a list binding",
            ),
            (
                "windows.resurrection.rows.List_item={rows=[{label=''}]}",
                "invalid control path",
            ),
            (
                "windows.warp_list.rows.list_warps={rows=[{label='a',group='b//c'}]}",
                "invalid control path",
            ),
            (
                "windows.warp_list.rows.list_warps={rows=[]}",
                "windows.warp_list.rows",
            ),
            (
                "windows.friends.rows.Btn_Add={rows=[{label='a'}]}",
                "not a list binding",
            ),
            (
                "windows.mail_address.rows.list_address={rows=[{label='a'}]}",
                "rows are not supported yet for the list list_address of the window mail_address",
            ),
            (
                "windows.hp_bar.rows.List_item={rows=[{label='a'}]}",
                "windows.hp_bar.rows",
            ),
            (
                &format!("windows.warp_list.rows.list_warps={{rows=[{many}]}}"),
                "windows.warp_list.rows",
            ),
            // Q-2482: a mark lies inside its row's group, so a row with marks has one; at most 8 marks.
            (
                "windows.friends.rows.List_Friends={rows=[{label='row_0/name',marks={online='row_0/icon'}}]}",
                "a mark must be a control inside the row's group",
            ),
            (
                "windows.friends.rows.List_Friends={rows=[{label='row_0/name',group='row_0',marks={online='row_1/icon'}}]}",
                "a mark must be a control inside the row's group",
            ),
            (
                "windows.friends.rows.List_Friends={rows=[{label='row_0/name',group='row_0',marks={online='row_0'}}]}",
                "a mark must be a control inside the row's group",
            ),
            (
                "windows.friends.rows.List_Friends={rows=[{label='row_0/name',group='row_0',marks={online='row_0//icon'}}]}",
                "invalid control path",
            ),
            (
                "windows.friends.rows.List_Friends={rows=[{label='row_0/name',group='row_0',marks={' '='row_0/icon'}}]}",
                "empty state",
            ),
            (
                &format!(
                    "windows.friends.rows.List_Friends={{rows=[{{label='row_0/name',group='row_0',marks={{{}}}}}]}}",
                    (0..9)
                        .map(|i| format!("s{i}='row_0/m{i}'"))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                "windows.friends.rows",
            ),
        ] {
            let error = load_hud(values).unwrap_err();
            assert!(error.contains(expected), "{values}: {error}");
        }
    }

    // UIS-035A (Q-2578): `below` is none by default and when empty, read as a control path, and refused when
    // the path is not one.
    #[test]
    fn uis_035a_q2578_row_lists_read_below_and_refuse_a_bad_path() {
        use super::super::list_rows;

        let rows =
            |below: &str| format!("windows.resurrection.rows.List_item={{rows=[{{label='t_0'}}]{below}}}");
        let plain = load_hud(&rows("")).unwrap();
        assert_eq!(
            list_rows(&plain, "resurrection", "List_item").unwrap().below,
            None
        );
        let empty = load_hud(&rows(",below=''")).unwrap();
        assert_eq!(
            list_rows(&empty, "resurrection", "List_item").unwrap().below,
            None
        );
        let bound = load_hud(&rows(",below='base_after'")).unwrap();
        assert_eq!(
            list_rows(&bound, "resurrection", "List_item")
                .unwrap()
                .below
                .as_deref(),
            Some("base_after")
        );
        for (values, expected) in [
            (rows(",below='base//after'"), "rows.List_item.below"),
            (rows(",below='/base_after'"), "invalid control path"),
            (rows(",below=3"), "windows.resurrection.rows"),
        ] {
            let error = load_hud(&values).unwrap_err();
            assert!(error.contains(expected), "{values}: {error}");
        }
    }
}
