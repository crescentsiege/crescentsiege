use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, de::Error};

use super::{
    CONDITION, EMPTY, FAILURE, I32, U32, WHITE, array, invalid, map, optional, read, record, symbol,
    u64_value,
};
use crate::{Entry, Problem, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType as V};

const CONTROL: V = V::String { max_len: 255 };
const TEXT: V = V::String { max_len: 2048 };
const U16: V = V::Int {
    min: 0,
    max: u16::MAX as i64,
};
const ROLE: V = V::Int { min: 0, max: 15 };
const MAX: u32 = crate::value::MAX_LIST_ITEMS;

macro_rules! rows {
    ($($name:ident: $ty:ty, $key:literal, $schema:expr, $default:expr, $fallback:expr;)*) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct Rows {
            $(pub $name: $ty,)*
        }

        impl Rows {
            pub fn from_profile(profile: &Profile) -> Self {
                Self { $($name: read(profile, $key).unwrap_or_else(|| $fallback),)* }
            }
        }

        pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
            $(schema.register(Entry::binding($key, $schema, $default, &$key.replace(['.', '_'], " ")))?;)*
            Ok(())
        }
    }
}

macro_rules! row {
    ($name:ident { $($(#[$meta:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Deserialize)]
        pub struct $name { $($(#[$meta])* pub $field: $ty,)* }
    };
}

macro_rules! enumeration {
    ($ty:ident { $($name:ident = $key:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
        pub enum $ty { $(#[serde(rename = $key)] $name,)* }

        impl $ty {
            pub const fn name(self) -> &'static str {
                match self { $(Self::$name => $key,)* }
            }
            pub(super) fn schema() -> V { V::enumeration(&[$($key),*]) }
        }
    };
}

enumeration!(CellRole {
    Inv = "inv", Shop = "shop", Storage = "storage", TradeOwn = "trade_own", TradePartner = "trade_partner",
    Loot = "loot", Service = "service", Copy = "copy", Hotkey = "hotkey", Stall = "stall",
    Board = "board", Mall = "mall",
});
enumeration!(CountDisplay { Count = "count", Durability = "durability", None = "none" });
enumeration!(ClickAction {
    Hotkey = "hotkey", Equip = "equip", Unequip = "unequip", Use = "use", SealInfo = "seal_info", None = "none",
});
// IWN-058 (Q-2596): `right` is new, for every tooltip.
enumeration!(Align { Centre = "centre", Left = "left", Right = "right" });
// IWN-058 (Q-2596): the header control a `tooltip.lines` row with `to` writes its text and colour into.
enumeration!(HeaderField { Heading = "heading", Name = "name", Grade = "grade", Kind = "kind", Durability = "durability" });
// IWN-088 (Q-2021): where a service's `confirm` box goes: the shared box centred on the screen (UIS-051), or a box of
// the service window's own, centred on it and moving with it.
enumeration!(ConfirmAt { Screen = "screen", Window = "window" });

row!(AreaKind {
    kind: cs_formats::layout::AreaKind, role: CellRole, #[serde(default, deserialize_with = "area_id")] area: String, #[serde(default)] offset: i32,
    #[serde(default)] window: String, #[serde(default)] slots: BTreeMap<String, u8>,
    #[serde(default)] cells: Option<Vec<u16>>,
    #[serde(default = "count_offset_zero", deserialize_with = "count_offset")] count_offset: Option<i32>,
});
fn count_offset_zero() -> Option<i32> {
    Some(0)
}
// IWN-002 (Q-2059): `count_offset = "none"` gives the row's cells no count string (`None` here).
fn count_offset<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i32>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum CountOffset {
        Offset(i32),
        Name(String),
    }

    match CountOffset::deserialize(deserializer)? {
        CountOffset::Offset(offset) => Ok(Some(offset)),
        CountOffset::Name(name) if name == "none" => Ok(None),
        CountOffset::Name(name) => Err(serde::de::Error::custom(format!(
            "count_offset must be an integer or \"none\", not \"{name}\""
        ))),
    }
}
fn area_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Area {
        Name(String),
        Number(u8),
    }

    Ok(match Area::deserialize(deserializer)? {
        Area::Name(name) => name,
        Area::Number(number) => number.to_string(),
    })
}

row!(Tint { when: String, colour: u32, #[serde(default)] windows: Vec<String>, #[serde(default)] roles: Vec<CellRole> });
row!(CountRule {
    when: String, show: CountDisplay, #[serde(default)] windows: Vec<String>,
    #[serde(default)] roles: Vec<CellRole>, hide_at_most: Option<u32>,
    /// IWN-006 (Q-2247): the row matches a cell only until the window itself first changes it after opening.
    #[serde(default)] opening: bool,
});
row!(ItemSound {
    when: String,
    sound: u32
});
row!(MoneyColour {
    at_least: Amount,
    colour: u32
});

/// A TOML amount can use a decimal string to represent all 64 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Amount(pub Option<u64>);

impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Int(i64),
            Text(String),
        }
        match Repr::deserialize(deserializer)? {
            Repr::Int(amount) => u64::try_from(amount)
                .map(Some)
                .map(Self)
                .map_err(D::Error::custom),
            Repr::Text(amount) => Ok(Self(amount.parse().ok())),
        }
    }
}

row!(EquipCheck {
    fail_when: String,
    text: String,
    #[serde(default = "fail_colour")]
    colour: u32
});
row!(BagButton {
    control: String,
    area: String
});
row!(RightClick {
    when: String,
    action: ClickAction
});
row!(Tab {
    control: String,
    window: String,
    active: Option<String>
});
row!(StatusLine { control: String, text: StatusText, #[serde(default)] colours: Vec<ColourRule> });
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum StatusText {
    Text(String),
    Rules(Vec<TextRule>),
}

row!(TextRule {
    when: String,
    text: String
});
row!(ServiceRefusal {
    when: String,
    text: String,
    colour: Option<u32>
});
row!(ServiceFailure {
    code: Option<String>,
    #[serde(default)] when: String,
    text: String,
    colour: Option<u32>
});
row!(StatusWarning {
    when: String,
    text: String,
    #[serde(default)]
    zone_rule_not: bool,
    /// IWN-033: shows the text in an OK message box (UIS-051) instead of an information line (Q-1600).
    #[serde(default, rename = "box")]
    open_box: bool
});
row!(ColourRule {
    when: String,
    colour: u32
});
row!(Title {
    control: String,
    #[serde(default)]
    tooltip: String,
    colour: Option<u32>,
    when: String,
    /// IWN-032 (Q-2056): the control is drawn only while `when` holds, and nothing is recoloured.
    #[serde(default)]
    show: bool
});
row!(Raise {
    control: String,
    stat: String
});
row!(TooltipLine {
    #[serde(default)] when: String, #[serde(default)] text: String,
    #[serde(default)] colours: Vec<ColourRule>, #[serde(default = "body")] style: String,
    #[serde(default = "centre")] align: Align, #[serde(default)] split: bool,
    #[serde(default)] rule: bool, #[serde(default)] tail: bool,
    // IWN-051 (Q-1038): passed to `tooltip_extra` by a `rule` row.
    #[serde(default)] part: String,
    // IWN-051 (Q-2019): adds no line; other rules' rows (seal, familiar) go here.
    #[serde(default)] extras: bool,
    // IWN-058 (Q-2596): with `tooltip.sections`, the header control this row writes into instead of a line.
    #[serde(default)] to: Option<HeaderField>,
    // IWN-058 (Q-2596): with `tooltip.sections`, the section (1 to 8) of a row without `to`.
    #[serde(default)] section: Option<u8>,
    // IWN-058 (Q-2596): with `tooltip.sections`, the text breaks at words to the box's width.
    #[serde(default)] wrap: bool,
});
row!(TooltipStyle {
    size: f32,
    #[serde(default)]
    bold: bool
});
row!(DurabilityPart { control: String, slots: Vec<u8>, #[serde(default)] when: String });
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceCellRole {
    Result,
    #[serde(untagged)]
    Input(u8),
}

row!(ServiceCell { role: ServiceCellRole, controls: Vec<String> });
row!(RoleCondition {
    role: u8,
    condition: String
});
row!(RoleText {
    role: u8,
    text: String
});
row!(LevelFrom {
    role: u8,
    column: String,
    text: String
});
row!(ZoneRule { when: String, zones: Vec<u16> });
row!(HotkeyLayout {
    slots: Vec<String>, icons: Vec<String>, names: Vec<String>, counts: Vec<String>,
    page: String, group: Option<String>,
});

/// IWN-089A (Q-2414): one run of frames that a perform reply plays for a success and a failure alike. `frames` are
/// controls of any kind in order (a group is one frame, with all it holds); without a `/` they are looked up in `group`
/// when it is set. `cover` shows with `group` from sending until the run ends.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ServiceRun {
    pub frames: Vec<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub cover: Option<String>,
    /// IWN-089A (Q-2544, Q-2547): the steps, one every `iwn.service_frame`, in which `cover` goes from clear to full
    /// before the second frame shows and back to clear after the last, the run's clock then starting on sending; 0 to
    /// 20, default 0 (there and gone at once, the frames starting with the reply).
    #[serde(default)]
    pub fade: u8,
}

/// IWN-089A (Q-2544): the most steps `iwn.services.<key>.run.fade` takes.
pub const MAX_RUN_FADE: u8 = 20;

impl ServiceRun {
    /// IWN-089A: the binding path of `control`, a frame or the cover: in `group` when it is set and `control` names no
    /// path of its own.
    pub fn in_group(&self, control: &str) -> Option<String> {
        let group = self.group.as_deref().filter(|group| !group.is_empty())?;
        (!control.contains('/')).then(|| format!("{group}/{control}"))
    }

    /// IWN-089A: the binding path of each frame, in order.
    pub fn frame_paths(&self) -> Vec<String> {
        self.frames
            .iter()
            .map(|frame| self.in_group(frame).unwrap_or_else(|| frame.clone()))
            .collect()
    }

    /// IWN-089A: the paths the cover may be found at: as given, then in `group`.
    pub fn cover_paths(&self) -> Vec<String> {
        self.cover
            .iter()
            .filter(|cover| !cover.is_empty())
            .flat_map(|cover| std::iter::once(cover.clone()).chain(self.in_group(cover)))
            .collect()
    }

    /// IWN-089A: every control path the run may bind: its group, the cover's paths and the frames'.
    pub fn controls(&self) -> Vec<String> {
        self.group
            .iter()
            .filter(|group| !group.is_empty())
            .cloned()
            .chain(self.cover_paths())
            .chain(self.frame_paths())
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ServicePrompts {
    pub idle: Option<String>,
    pub staged: Option<String>,
    pub rolling: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Service {
    pub cells: Vec<ServiceCell>,
    pub refusals: Vec<ServiceRefusal>,
    pub failures: Vec<ServiceFailure>,
    pub roulette: BTreeMap<String, Vec<u32>>,
    pub result_cells: Vec<String>,
    pub prompts: ServicePrompts,
    pub text_when: Vec<RoleCondition>,
    pub confirms: Vec<TextRule>,
    pub needs_target: Vec<RoleText>,
    pub level_from: Option<LevelFrom>,
    pub final_name: bool,
    /// IWN-088 (Q-2021): `screen` posts the shared `confirm` box; `window` gives the window a box of its own.
    pub confirm_at: ConfirmAt,
    /// IWN-088 (Q-2021): the nation whose message-box layout a `window` box is drawn from; absent, the player's.
    pub confirm_layout_nation: Option<u8>,
    /// IWN-089A (Q-2414): one run of frames for both outcomes in place of IWN-089's covers and frame rows; absent,
    /// IWN-089 unchanged.
    pub run: Option<ServiceRun>,
    /// IWN-088 (Q-2506): the line an empty `required` or `secret` text prints; default `items.service.text_needed`.
    pub text_needed: String,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            cells: Vec::new(),
            refusals: Vec::new(),
            failures: Vec::new(),
            roulette: BTreeMap::new(),
            result_cells: vec!["a_result".into()],
            prompts: ServicePrompts::default(),
            text_when: Vec::new(),
            confirms: Vec::new(),
            needs_target: Vec::new(),
            level_from: None,
            final_name: false,
            confirm_at: ConfirmAt::Screen,
            confirm_layout_nation: None,
            run: None,
            text_needed: super::ItemString::ServiceTextNeeded.descriptor().id.into(),
        }
    }
}

impl Service {
    /// The FAM-100 result row takes precedence over IWN-089's separate list.
    pub fn result_controls(&self) -> &[String] {
        self.cells
            .iter()
            .find(|cell| cell.role == ServiceCellRole::Result)
            .map_or(self.result_cells.as_slice(), |cell| cell.controls.as_slice())
    }
}

fn fail_colour() -> u32 {
    FAILURE
}
fn body() -> String {
    "body".into()
}
fn centre() -> Align {
    Align::Centre
}

fn text_rule() -> V {
    record(&[("when", CONDITION), ("text", V::StringId)], &[])
}

fn colours() -> V {
    array(record(&[("when", CONDITION), ("colour", U32)], &[]), MAX)
}

fn area_kind() -> V {
    record(
        &[
            ("kind", V::OneOf(vec![V::string(255), U16])),
            ("role", CellRole::schema()),
        ],
        &[
            ("area", V::OneOf(vec![V::string(64), ROLE])),
            ("offset", I32),
            ("window", V::string(64)),
            ("slots", map(V::string(5), V::int(0, 31), 32)),
            ("cells", array(U16, 1024)),
            ("count_offset", V::OneOf(vec![I32, V::enumeration(&["none"])])),
        ],
    )
}

fn services() -> V {
    let controls = V::list(CONTROL, 1, 9);
    let text = V::string(cs_formats::table::ids::MAX_STRING_ID_LEN as u32);
    let codes: Vec<_> = super::ItemString::ALL
        .iter()
        .filter_map(|item| item.descriptor().id.strip_prefix("items.code."))
        .filter(|code| *code != "ok")
        .collect();
    let refusals = array(
        record(&[("when", CONDITION), ("text", text.clone())], &[("colour", U32)]),
        64,
    );
    let failures = array(
        record(
            &[("text", text)],
            &[
                ("code", V::enumeration(&codes)),
                ("when", CONDITION),
                ("colour", U32),
            ],
        ),
        32,
    );
    map(
        symbol(64),
        record(
            &[],
            &[
                (
                    "cells",
                    array(
                        record(
                            &[
                                ("role", V::OneOf(vec![ROLE, V::enumeration(&["result"])])),
                                ("controls", controls),
                            ],
                            &[],
                        ),
                        9,
                    ),
                ),
                ("refusals", refusals),
                ("failures", failures),
                ("roulette", map(V::string(10), array(U32, 1024), 65_536)),
                ("result_cells", array(CONTROL, 32)),
                (
                    "prompts",
                    record(
                        &[],
                        &[
                            ("idle", V::StringId),
                            ("staged", V::StringId),
                            ("rolling", V::StringId),
                        ],
                    ),
                ),
                (
                    "text_when",
                    array(record(&[("role", ROLE), ("condition", CONDITION)], &[]), 8),
                ),
                ("confirms", array(text_rule(), 64)),
                (
                    "needs_target",
                    array(record(&[("role", ROLE), ("text", V::StringId)], &[]), 8),
                ),
                (
                    "level_from",
                    optional(record(
                        &[("role", ROLE), ("column", symbol(64)), ("text", V::StringId)],
                        &[],
                    )),
                ),
                ("final_name", V::Bool),
                ("confirm_at", ConfirmAt::schema()),
                ("confirm_layout_nation", V::Int { min: 0, max: 255 }),
                // IWN-089A (Q-2414): 1 to 64 frames, the group that holds them and a cover, both optional; Q-2544: the
                // cover's fade, 0 to 20 steps.
                (
                    "run",
                    record(
                        &[("frames", V::list(CONTROL, 1, 64))],
                        &[
                            ("group", CONTROL),
                            ("cover", CONTROL),
                            (
                                "fade",
                                V::Int {
                                    min: 0,
                                    max: i64::from(MAX_RUN_FADE),
                                },
                            ),
                        ],
                    ),
                ),
                // IWN-088 (Q-2506): the service's own line for an empty required or secret text.
                ("text_needed", V::StringId),
            ],
        ),
        256,
    )
}

/// IWN-051's row fields, shared by every list of item tooltip rows.
fn tooltip_line_fields() -> Vec<(&'static str, V)> {
    vec![
        ("when", CONDITION),
        ("text", TEXT),
        ("colours", colours()),
        ("style", symbol(64)),
        ("align", Align::schema()),
        ("split", V::Bool),
        ("rule", V::Bool),
        ("tail", V::Bool),
        ("part", V::string(32)),
        ("extras", V::Bool),
    ]
}

pub(in crate::engine) fn tooltip_line() -> V {
    record(&[], &tooltip_line_fields())
}

/// IWN-058 (Q-2596): the most sections a sectioned tooltip has.
pub const TOOLTIP_SECTION_COUNT: u8 = 8;

/// IWN-058 (Q-2596): a section number, 1 to 8.
pub(super) fn section_number() -> V {
    V::int(1, i64::from(TOOLTIP_SECTION_COUNT))
}

/// IWN-051's row with IWN-058's `to`, `section` and `wrap` (Q-2596).
fn tooltip_lines() -> V {
    let mut fields = tooltip_line_fields();
    fields.extend([
        ("to", HeaderField::schema()),
        ("section", section_number()),
        ("wrap", V::Bool),
    ]);
    array(record(&[], &fields), 256)
}

fn money_colours() -> V {
    array(record(&[("at_least", u64_value()), ("colour", U32)], &[]), 16)
}

fn status_lines() -> V {
    array(
        record(
            &[
                ("control", CONTROL),
                ("text", V::OneOf(vec![V::StringId, array(text_rule(), MAX)])),
            ],
            &[("colours", colours())],
        ),
        64,
    )
}

fn hotkey_layouts() -> V {
    array(
        record(
            &[
                ("slots", array(CONTROL, 12)),
                ("icons", array(CONTROL, 12)),
                ("names", array(CONTROL, 12)),
                ("counts", array(CONTROL, 12)),
                ("page", CONTROL),
            ],
            &[("group", CONTROL)],
        ),
        4,
    )
}

rows! {
    area_kinds: Vec<AreaKind>, "iwn.area_kinds", array(area_kind(), 32), EMPTY, Vec::new();
    tints: Vec<Tint>, "iwn.tints",
        array(record(&[("when", CONDITION), ("colour", U32)], &[("windows", array(symbol(64), MAX)), ("roles", array(CellRole::schema(), 12))]), 16),
        vec![fields([("when", "durability = 0 & durability_max > 0".into()), ("colour", 0x64C8_1414u32.into()), ("windows", vec!["inventory"].into())])],
        vec![Tint { when: "durability = 0 & durability_max > 0".into(), colour: 0x64C8_1414, windows: vec!["inventory".into()], roles: Vec::new() }];
    count_rules: Vec<CountRule>, "iwn.count_rules",
        array(record(&[("when", CONDITION), ("show", CountDisplay::schema())], &[
            ("windows", array(symbol(64), MAX)), ("roles", array(CellRole::schema(), 12)), ("hide_at_most", optional(U32)),
            ("opening", V::Bool),
        ]), 8),
        vec![fields([("when", "stack_max > 1".into()), ("show", "count".into())])],
        vec![CountRule { when: "stack_max > 1".into(), show: CountDisplay::Count, windows: Vec::new(), roles: Vec::new(), hide_at_most: None, opening: false }];
    sounds: Vec<ItemSound>, "iwn.sounds", array(record(&[("when", CONDITION), ("sound", U32)], &[]), 16), EMPTY, Vec::new();
    money_colours: Vec<MoneyColour>, "iwn.money_colours", money_colours(), EMPTY, Vec::new();
    equip_checks: Vec<EquipCheck>, "iwn.equip_checks",
        array(record(&[("fail_when", CONDITION), ("text", V::StringId)], &[("colour", U32)]), 32),
        vec![fields([("fail_when", "requirement_failed".into()), ("text", "items.cannot_equip".into())])],
        vec![EquipCheck { fail_when: "requirement_failed".into(), text: "items.cannot_equip".into(), colour: FAILURE }];
    bag_buttons: Vec<BagButton>, "iwn.inventory.bag_buttons",
        array(record(&[("control", CONTROL), ("area", V::string(64))], &[]), 8), EMPTY, Vec::new();
    right_click: Vec<RightClick>, "iwn.inventory.right_click",
        array(record(&[("when", CONDITION), ("action", ClickAction::schema())], &[]), 16),
        right_click_defaults().into_iter().map(|(when, action)| fields([("when", when.into()), ("action", action.name().into())])).collect::<Vec<_>>(),
        right_click_defaults().into_iter().map(|(when, action)| RightClick { when: when.into(), action }).collect();
    status_tabs: Vec<Tab>, "iwn.status.tabs",
        array(record(&[("control", CONTROL), ("window", symbol(64))], &[("active", CONTROL)]), 8), EMPTY, Vec::new();
    status_lines: Vec<StatusLine>, "iwn.status.lines", status_lines(), EMPTY, Vec::new();
    status_titles: Vec<Title>, "iwn.status.titles",
        array(record(&[("control", CONTROL), ("when", CONDITION)], &[("tooltip", V::StringId), ("colour", U32), ("show", V::Bool)]), 16),
        EMPTY, Vec::new();
    status_raise: Vec<Raise>, "iwn.status.raise",
        array(record(&[("control", CONTROL), ("stat", symbol(64))], &[]), 16), EMPTY, Vec::new();
    status_warnings: Vec<StatusWarning>, "iwn.status.warnings", array(
        record(&[("when", CONDITION), ("text", V::StringId)], &[("zone_rule_not", V::Bool), ("box", V::Bool)]), 8
    ), EMPTY, Vec::new();
    tooltip_lines: Vec<TooltipLine>, "tooltip.lines", tooltip_lines(), tooltip_defaults(), default_tooltip_lines();
    tooltip_styles: BTreeMap<String, TooltipStyle>, "tooltip.styles",
        map(symbol(64), record(&[("size", V::float(0.0, f64::from(f32::MAX)))], &[("bold", V::Bool)]), 8),
        ProfileValue::Record(styles_default().into_iter().map(|(name, size, bold)| (name.into(), fields([("size", size.into()), ("bold", bold.into())]))).collect()),
        styles_default().into_iter().map(|(name, size, bold)| (name.into(), TooltipStyle { size, bold })).collect();
    durability_parts: Vec<DurabilityPart>, "iwn.durability.parts",
        array(record(&[("control", CONTROL), ("slots", array(V::int(0, 31), 32))], &[("when", CONDITION)]), 16), EMPTY, Vec::new();
    trade_name_colours: Vec<ColourRule>, "iwn.trade.name_colours", array(record(&[("when", CONDITION), ("colour", U32)], &[]), 64), EMPTY, Vec::new();
    trade_money_colours: Vec<MoneyColour>, "iwn.trade.money_colours", money_colours(), EMPTY, Vec::new();
    services: BTreeMap<String, Service>, "iwn.services", services(), ProfileValue::Record(BTreeMap::new()), BTreeMap::new();
    hotkey_zone_rules: Vec<ZoneRule>, "hotkeys.zone_rules",
        array(record(&[("when", CONDITION), ("zones", array(U16, MAX))], &[]), 16), EMPTY, Vec::new();
    hotkey_layouts: Vec<HotkeyLayout>, "hotkeys.window.layouts", hotkey_layouts(), EMPTY, Vec::new();
}

fn fields<const N: usize>(values: [(&str, ProfileValue); N]) -> ProfileValue {
    ProfileValue::Record(
        values
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
    )
}

fn right_click_defaults() -> [(&'static str, ClickAction); 4] {
    [
        ("holds_character", ClickAction::SealInfo),
        ("worn", ClickAction::Unequip),
        ("slots != []", ClickAction::Equip),
        ("use_skill != null", ClickAction::Use),
    ]
}

fn styles_default() -> [(&'static str, f32, bool); 2] {
    [("title", 13.0, true), ("body", 11.0, false)]
}

fn tooltip_text() -> [(&'static str, &'static str, &'static str, bool); 2] {
    [
        ("", "{name}", "title", false),
        ("description != null", "{description}", "body", true),
    ]
}

fn tooltip_defaults() -> Vec<ProfileValue> {
    tooltip_text()
        .into_iter()
        .map(|(when, text, style, tail)| {
            fields([
                ("when", when.into()),
                ("text", text.into()),
                ("style", style.into()),
                ("tail", tail.into()),
                ("split", tail.into()),
            ])
        })
        .collect()
}

fn default_tooltip_lines() -> Vec<TooltipLine> {
    tooltip_text()
        .into_iter()
        .map(|(when, text, style, tail)| TooltipLine {
            when: when.into(),
            text: text.into(),
            colours: Vec::new(),
            style: style.into(),
            align: Align::Centre,
            split: tail,
            rule: false,
            tail,
            part: String::new(),
            extras: false,
            to: None,
            section: None,
            wrap: false,
        })
        .collect()
}

pub fn money_colour(colours: &[MoneyColour], amount: u64) -> u32 {
    colours
        .iter()
        .find(|row| row.at_least.0.is_some_and(|min| amount >= min))
        .map_or(WHITE, |row| row.colour)
}

pub(super) fn validate(rows: &Rows, problems: &mut Vec<Problem>) {
    for (index, row) in rows.trade_name_colours.iter().enumerate() {
        if !super::super::hud::colour_condition(&row.when) {
            invalid(
                problems,
                &format!("iwn.trade.name_colours[{index}].when"),
                "invalid HUD colour condition",
            );
        }
    }
    for (key, colours) in [
        ("iwn.money_colours", &rows.money_colours),
        ("iwn.trade.money_colours", &rows.trade_money_colours),
    ] {
        let mut previous = u64::MAX;
        for (index, row) in colours.iter().enumerate() {
            let Some(amount) = row.at_least.0 else {
                invalid(
                    problems,
                    &format!("{key}[{index}].at_least"),
                    "expected an unsigned 64-bit amount",
                );
                continue;
            };
            if amount > previous {
                invalid(
                    problems,
                    &format!("{key}[{index}].at_least"),
                    "thresholds must be in descending order",
                );
            }
            previous = amount;
        }
    }
    for (index, line) in rows.tooltip_lines.iter().enumerate() {
        if !rows.tooltip_styles.contains_key(&line.style) {
            invalid(
                problems,
                &format!("tooltip.lines[{index}].style"),
                "unknown tooltip style",
            );
        }
    }
    for (index, row) in rows.area_kinds.iter().enumerate() {
        if row
            .cells
            .as_ref()
            .is_some_and(|cells| cells.iter().collect::<BTreeSet<_>>().len() != cells.len())
        {
            invalid(
                problems,
                &format!("iwn.area_kinds[{index}].cells"),
                "cell numbers must be distinct",
            );
        }
        if row.role == CellRole::Inv && row.area.parse::<u16>().is_ok_and(|id| id > 15) {
            invalid(
                problems,
                &format!("iwn.area_kinds[{index}].area"),
                "inventory area number exceeds 15",
            );
        }
        if matches!(&row.kind, cs_formats::layout::AreaKind::Name(name) if name.trim().is_empty()) {
            invalid(
                problems,
                &format!("iwn.area_kinds[{index}].kind"),
                "expected an area kind name or number",
            );
        }
        if row.role == CellRole::Inv && row.area.is_empty() {
            invalid(
                problems,
                &format!("iwn.area_kinds[{index}].area"),
                "inventory cells require an area",
            );
        }
        for key in row
            .slots
            .keys()
            .filter(|key| !key.parse::<u16>().is_ok_and(|n| n.to_string() == **key))
        {
            invalid(
                problems,
                &format!("iwn.area_kinds[{index}].slots.{key}"),
                "expected a cell number",
            );
        }
    }
    for (key, service) in &rows.services {
        for (group, texts) in [
            (
                "refusals",
                service.refusals.iter().map(|row| &row.text).collect::<Vec<_>>(),
            ),
            ("failures", service.failures.iter().map(|row| &row.text).collect()),
        ] {
            for (index, text) in texts.into_iter().enumerate() {
                if !text.is_empty() && !cs_formats::table::ids::is_valid_string_id(text) {
                    invalid(
                        problems,
                        &format!("iwn.services.{key}.{group}[{index}].text"),
                        "expected a string ID or empty text",
                    );
                }
            }
        }
        let result_count = service
            .cells
            .iter()
            .filter(|cell| cell.role == ServiceCellRole::Result)
            .count();
        if service.cells.len() - result_count > 8 || result_count > 1 {
            invalid(
                problems,
                &format!("iwn.services.{key}.cells"),
                "expected up to eight input rows and one result row",
            );
        }
        for item in service.roulette.keys().filter(|item| {
            !item
                .parse::<u32>()
                .is_ok_and(|id| id.to_string() == item.as_str())
        }) {
            invalid(
                problems,
                &format!("iwn.services.{key}.roulette.{item}"),
                "expected an item number",
            );
        }
    }
}
