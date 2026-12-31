//! Item-window profile declarations and typed accessors (IWN-100).

pub(super) mod conditions;
pub mod layouts;
pub(super) mod rows;
mod strings;

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::hud::{MAX_BINDINGS, valid_control_path};

use cs_formats::cursor::CursorState;
use serde::Deserialize;

use crate::{
    Entry, Problem, Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError, ValueType as V,
    engine::profile_fields::{self, array, map, optional, read, record, scalar_settings, symbol},
};

use super::merchant_profile::{PreviewLight, preview_light_type, preview_light_with};

pub use conditions::Conditions;
pub(crate) use conditions::defaults;
pub use rows::*;
pub use strings::{
    ItemExtraString, ItemString, MONEY_TEXT, MerchantString, WEIGHT_TEXT, builtin_english, money_template,
    weight_template,
};

pub const FILE: &str = "profile/ui/items.toml";
pub(crate) const GROUPS: &[&str] = &["iwn", "tooltip", "hotkeys"];
pub(crate) fn contains_key(name: &str) -> bool {
    name.starts_with("iwn.")
        || name.starts_with("tooltip.")
        || matches!(
            name,
            "hotkeys.item_mode"
                | "hotkeys.count_mode"
                | "hotkeys.recheck"
                | "hotkeys.zone_rules"
                | "hotkeys.mirror_layouts"
                | "hotkeys.shared_cooldown"
                | "hotkeys.window.layouts"
        )
}

const EMPTY: ProfileValue = ProfileValue::List(Vec::new());
const WHITE: u32 = 0xFFFF_FFFF;
const FAILURE: u32 = 0xFFFF_3B3B;
const U32: V = V::Int {
    min: 0,
    max: u32::MAX as i64,
};
const I32: V = V::Int {
    min: i32::MIN as i64,
    max: i32::MAX as i64,
};
const FRACTION: V = V::Float { min: 0.0, max: 1.0 };
const CONDITION: V = V::String { max_len: 65_536 };

/// The `InventoryUpdate` reason names (specs/32), as `iwn.money_lines.reasons` lists them (IWN-097).
pub const INVENTORY_REASONS: &[&str] = &[
    "move",
    "pick_up",
    "buy",
    "sell",
    "use",
    "wear",
    "repair",
    "service",
    "trade",
    "storage",
    "script",
    "gm",
    "expire",
    "destroy",
    "drop",
    "other",
    "mail",
    "clan",
    "war",
    "quest",
    "skill",
    "fee",
    "companion",
    "stall",
    "mall",
    "seal",
];

fn u64_value() -> V {
    // TOML has signed integers. Decimal strings allow values above i64::MAX.
    V::OneOf(vec![V::int(0, i64::MAX), V::string(20)])
}

scalar_settings!(Settings, register_scalars, {
    tint_disabled: u32 = 0xA028_2828u32, "iwn.tint_disabled", constant(U32), "Tint on disabled hotkeys.";
    count_hide_at_most: u32 = 1, "iwn.count_hide_at_most", constant(U32), "Default minimum visible count or durability.";
    sound_money: u32 = 0, "iwn.sound_money", constant(U32), "Money transfer sound ID.";
    sound_repair: u32 = 0, "iwn.sound_repair", constant(U32), "Successful repair sound ID.";
    money_text: String = String::from(MONEY_TEXT), "iwn.money_text", constant(V::StringId), "String ID of the money text.";
    weight_text: String = String::from(WEIGHT_TEXT), "iwn.weight_text", constant(V::StringId), "String ID of the weight and capacity text.";
    weight_divisor: u32 = 1, "iwn.weight_divisor", constant(V::int(1, 1000)), "Scale divisor for displayed weight.";
    weight_decimals: u8 = 0, "iwn.weight_decimals", constant(V::int(0, 3)), "Decimal places for weight.";
    reply_timeout: f32 = 10.0, "iwn.reply_timeout", constant(V::float(1.0, 60.0)), "Item reply timeout in seconds.";
    fail_colour: u32 = FAILURE, "iwn.fail_colour", constant(U32), "Item failure text colour.";
    count_dialog_above: i32 = 80, "iwn.count_dialog.above", constant(I32), "Count dialog vertical offset.";
    buy_count_start: u32 = 1, "iwn.shop.buy_count_start", constant(U32), "Initial shop purchase count, or empty at zero.";
    shop_right_click_buy: bool = true, "iwn.shop.right_click_buy", switch(V::Bool), "Buy when right-clicking a shop item.";
    shop_right_click_sell: bool = false, "iwn.shop.right_click_sell", switch(V::Bool), "Sell when right-clicking a bag item in the shop.";
    storage_right_click_move: bool = false, "iwn.storage.right_click_move", switch(V::Bool), "Move a right-clicked item to the other side of storage.";
    storage_swap: bool = true, "iwn.storage.swap", switch(V::Bool), "Swap occupied cells within storage.";
    page_wheel: bool = false, "iwn.page_wheel", switch(V::Bool), "Page the focused shop or storage with the wheel.";
    shop_notice_colour: u32 = WHITE, "iwn.shop.notice_colour", constant(U32), "Shop notice colour.";
    loot_notice_colour: u32 = WHITE, "iwn.loot.notice_colour", constant(U32), "Party loot notice colour.";
    loot_notice_item_colour: bool = false, "iwn.loot.notice_item_colour", switch(V::Bool), "Print an item's loot notice in its tooltip's title colour.";
    money_line_gain_colour: u32 = WHITE, "iwn.money_lines.gain_colour", constant(U32), "Colour of a money gain line.";
    money_line_loss_colour: u32 = WHITE, "iwn.money_lines.loss_colour", constant(U32), "Colour of a money loss line.";
    bag_confirm: bool = false, "iwn.inventory.bag_confirm", switch(V::Bool), "Confirm equipping an item that expands an area.";
    tooltip_max_lines: u8 = 40, "tooltip.max_lines", constant(V::int(1, 40)), "Maximum number of drawn tooltip lines.";
    tooltip_pad_width: i32 = 42, "tooltip.pad_width", constant(I32), "Width added to measured tooltip text.";
    tooltip_pad_bottom: i32 = 9, "tooltip.pad_bottom", constant(I32), "Padding below the tooltip's last line.";
    tooltip_offset_x: i32 = 26, "tooltip.offset_x", constant(I32), "Tooltip offset to the right of the cursor.";
    tooltip_fixed_lines: bool = false, "tooltip.fixed_lines", switch(V::Bool), "Use line rectangles from the layout.";
    tooltip_money_line: String = String::from("{count:int} {name}"), "tooltip.money_line", constant(V::string(2048)), "Format for a money item's single line.";
    repair_price_colour: u32 = 0xFFFF_FF00u32, "iwn.repair.price_colour", constant(U32), "Repair tooltip price colour.";
    repair_short_colour: u32 = 0xFFDD_0000u32, "iwn.repair.short_colour", constant(U32), "Price colour when repair is unaffordable.";
    repair_right_edge: u32 = 0, "iwn.repair.right_edge", constant(U32), "Right boundary for repair tooltips, or zero for viewport width.";
    durability_warn_below: f32 = 0.3, "iwn.durability.warn_below", constant(FRACTION), "Durability warning fraction.";
    trade_local_checks: bool = true, "iwn.trade.local_checks", switch(V::Bool), "Check trade requests locally.";
    trade_asking_colour: u32 = WHITE, "iwn.trade.asking_colour", constant(U32), "Colour of the line printed on asking to trade.";
    menu_detail_box: bool = false, "iwn.menu.detail_box", switch(V::Bool), "Show refused NPC menu detail in an OK box.";
    roulette_step: f32 = 0.05, "iwn.roulette_step", constant(seconds()), "Seconds between service roulette steps.";
    service_frame: f32 = 0.1, "iwn.service_frame", constant(seconds()), "Seconds per service animation frame.";
    cover_step: f32 = 0.05, "iwn.cover_step", constant(seconds()), "Seconds per service cover step.";
    cover_steps: u8 = 9, "iwn.cover_steps", constant(V::int(1, 60)), "Number of service cover steps.";
    hotkeys_mirror_layouts: bool = false, "hotkeys.mirror_layouts", switch(V::Bool), "Mirror item skill assignments across layouts.";
    hotkeys_shared_cooldown: f32 = 0.0, "hotkeys.shared_cooldown", constant(V::float(0.0, 10.0)), "Shared item and skill hotkey cooldown in seconds.";
});

fn seconds() -> V {
    V::float(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX))
}

/// Framing, texture sampling and light for the inventory character preview (IWN-023).
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct InventoryPreview {
    pub fit: f32,
    pub fit_form: f32,
    pub pitch: f32,
    pub turn: f32,
    #[serde(default)]
    pub filter: PreviewFilter,
    pub light: PreviewLight,
}

/// How an area model preview samples its textures (IWN-023, Q-2030).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewFilter {
    /// The nearest texel of each texture's top level as loaded, with no mipmaps, as the windows around it sample.
    #[default]
    Point,
    /// As the world filters: the profile's `render.filter`, `render.mip_filter` and `render.lod_bias`.
    Linear,
}

impl PreviewFilter {
    pub const NAMES: [&str; 2] = ["point", "linear"];
}

impl InventoryPreview {
    pub fn from_profile(profile: &Profile) -> Option<Self> {
        read(profile, "iwn.preview")
    }
}

/// FAM-032A (Q-2567): the familiar pages' model framing and light, in place of `iwn.preview`; unset by default.
pub const FAMILIAR_PREVIEW: &str = "fam.preview";

/// FAM-032A (Q-2567): `fam.preview`, `iwn.preview`'s keys for the familiar pages' model areas, with two more in
/// `light`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct FamiliarPreview {
    pub fit: f32,
    pub fit_form: f32,
    pub pitch: f32,
    pub turn: f32,
    #[serde(default)]
    pub filter: PreviewFilter,
    pub light: FamiliarLight,
}

/// FAM-032A (Q-2567): `fam.preview.light`, `iwn.preview.light`'s keys and two more.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct FamiliarLight {
    pub position: [f32; 3],
    /// This many times the model's drawn height (CHR-004 × its scale) is added to `position`'s y; default 0.
    #[serde(default)]
    pub by_height: f32,
    pub colour: u32,
    pub attenuation: f32,
    pub range: f32,
    /// The world's support light (ENV-051) lights the model too; default false.
    #[serde(default)]
    pub support: bool,
}

impl FamiliarPreview {
    /// `fam.preview` as written; none when unset.
    pub fn from_profile(profile: &Profile) -> Option<Self> {
        read(profile, FAMILIAR_PREVIEW)
    }

    /// The familiar pages' model framing and light: `fam.preview`, or without it `iwn.preview` as it is.
    pub fn for_familiar(profile: &Profile) -> Option<Self> {
        Self::from_profile(profile).or_else(|| InventoryPreview::from_profile(profile).map(Self::from))
    }

    /// The framing, sampling and light as `iwn.preview` holds them, the light at `position` as written.
    pub fn inventory(self) -> InventoryPreview {
        let FamiliarLight {
            position,
            colour,
            attenuation,
            range,
            ..
        } = self.light;
        InventoryPreview {
            fit: self.fit,
            fit_form: self.fit_form,
            pitch: self.pitch,
            turn: self.turn,
            filter: self.filter,
            light: PreviewLight {
                position,
                colour,
                attenuation,
                range,
            },
        }
    }
}

impl From<InventoryPreview> for FamiliarPreview {
    /// `iwn.preview` as it is: its light rises with no height and brings no support light.
    fn from(preview: InventoryPreview) -> Self {
        let PreviewLight {
            position,
            colour,
            attenuation,
            range,
        } = preview.light;
        Self {
            fit: preview.fit,
            fit_form: preview.fit_form,
            pitch: preview.pitch,
            turn: preview.turn,
            filter: preview.filter,
            light: FamiliarLight {
                position,
                by_height: 0.0,
                colour,
                attenuation,
                range,
                support: false,
            },
        }
    }
}

/// IWN-062 (Q-2284): the shop window's title pictures, `[{ control, shops }]`; `shops` lists `[first, last]` shop ID
/// ranges, ends included, absent = every shop.
pub const SHOP_TITLES: &str = "iwn.shop.titles";

/// IWN-063A (Q-2413): the shop's basket, `{ cells, counts, buy, sell }`; absent, the shop buys and sells by IWN-063
/// alone.
pub const SHOP_BASKET: &str = "iwn.shop.basket";

/// IWN-063A (Q-2413): the most basket cells `iwn.shop.basket.cells` lists.
pub const SHOP_BASKET_CELLS: usize = 28;

/// IWN-063A (Q-2413): `iwn.shop.basket`. `cells` are the basket's cell controls in order; `counts` (Q-2583,
/// optional) the text controls that show each cell's count, as many as `cells`; `buy` and `sell` name each mode's
/// controls.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ShopBasket {
    pub cells: Vec<String>,
    #[serde(default)]
    pub counts: Option<Vec<String>>,
    pub buy: BasketMode,
    pub sell: BasketMode,
}

/// IWN-063A (Q-2413): one mode's controls in the shop basket, as control paths. `tab` is the button that leads into
/// this mode and may lie in the other mode's `group`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BasketMode {
    pub group: String,
    pub tab: String,
    pub commit: String,
    pub total: String,
    #[serde(default)]
    pub clear: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub info: Option<String>,
}

impl ShopBasket {
    /// IWN-063A: the profile's basket, or none when `iwn.shop.basket` is absent.
    pub fn from_profile(profile: &Profile) -> Option<Self> {
        read(profile, SHOP_BASKET)
    }

    fn schema() -> V {
        let path = V::string(255);
        let mode = record(
            &[
                ("group", path.clone()),
                ("tab", path.clone()),
                ("commit", path.clone()),
                ("total", path.clone()),
            ],
            &[
                ("clear", path.clone()),
                ("label", path.clone()),
                ("info", path.clone()),
            ],
        );
        optional(record(
            &[
                ("cells", V::list(path.clone(), 1, SHOP_BASKET_CELLS as u32)),
                ("buy", mode.clone()),
                ("sell", mode),
            ],
            // Q-2583: profiles written before the key show no counts.
            &[("counts", V::list(path, 1, SHOP_BASKET_CELLS as u32))],
        ))
    }

    /// IWN-063A: every path names a control, and no cell is listed twice; `counts` (Q-2583), when given, likewise,
    /// and has as many entries as `cells`.
    fn validate(&self, problems: &mut Vec<Problem>) {
        let path = |value: &str| !value.trim().is_empty() && valid_control_path(value);
        let lists = [("cells", Some(&self.cells)), ("counts", self.counts.as_ref())];
        for (name, list) in lists.into_iter().filter_map(|(name, list)| Some((name, list?))) {
            let mut seen = BTreeSet::new();
            for (index, entry) in list.iter().enumerate() {
                if !path(entry) || !seen.insert(entry.to_ascii_lowercase()) {
                    invalid(
                        problems,
                        &format!("{SHOP_BASKET}.{name}[{index}]"),
                        "invalid or repeated control path",
                    );
                }
            }
        }
        if let Some(counts) = &self.counts
            && counts.len() != self.cells.len()
        {
            invalid(
                problems,
                &format!("{SHOP_BASKET}.counts"),
                format!("expected {} text controls, one per cell", self.cells.len()),
            );
        }
        for (name, mode) in [("buy", &self.buy), ("sell", &self.sell)] {
            let required = [
                ("group", Some(&mode.group)),
                ("tab", Some(&mode.tab)),
                ("commit", Some(&mode.commit)),
                ("total", Some(&mode.total)),
            ];
            let extra = [
                ("clear", mode.clear.as_ref()),
                ("label", mode.label.as_ref()),
                ("info", mode.info.as_ref()),
            ];
            for (field, value) in required.into_iter().chain(extra) {
                if value.is_some_and(|value| !path(value)) {
                    invalid(
                        problems,
                        &format!("{SHOP_BASKET}.{name}.{field}"),
                        "invalid control path",
                    );
                }
            }
        }
    }
}

/// IWN-083A (Q-2597): the `trade` window's list of what the partner put in, `{ list, text }`; absent, nothing is
/// written.
pub const TRADE_LOG: &str = "iwn.trade.log";

/// IWN-083A (Q-2597): `iwn.trade.log`. `list` is the path of a list control of the `trade` window, `text` the string
/// key of each line, whose `{item}` is the item's name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TradeLog {
    pub list: String,
    pub text: String,
}

impl TradeLog {
    /// IWN-083A: the profile's trade log, or none when `iwn.trade.log` is absent.
    pub fn from_profile(profile: &Profile) -> Option<Self> {
        read(profile, TRADE_LOG)
    }

    fn schema() -> V {
        optional(record(&[("list", V::string(255)), ("text", V::StringId)], &[]))
    }

    /// IWN-083A: `list` names a control.
    fn validate(&self, problems: &mut Vec<Problem>) {
        if self.list.trim().is_empty() || !valid_control_path(&self.list) {
            invalid(problems, &format!("{TRADE_LOG}.list"), "invalid control path");
        }
    }
}

/// IWN-058 (Q-2596): `item_info` drawn as a header and up to 8 sections; absent, IWN-052 and IWN-053 as they are.
pub const TOOLTIP_SECTIONS: &str = "tooltip.sections";

/// IWN-058 (Q-2596): the most line controls `tooltip.sections.lines` lists.
pub const TOOLTIP_SECTION_LINES: usize = 40;

/// IWN-058A (Q-2596): the key `tooltip.sections.compare.key` holds by default.
pub const COMPARE_KEY: &str = "ctrl";

/// IWN-058 (Q-2596): `tooltip.sections`. Every control is a path in the `item_info` layout, followed from its root.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TooltipSections {
    /// The header's controls, each optional.
    #[serde(default)]
    pub header: TooltipHeader,
    /// The line controls in order, 1 to 40.
    pub lines: Vec<String>,
    /// The bar images in order, at most 8; default none.
    #[serde(default)]
    pub bars: Vec<String>,
    /// The sections (1 to 8) after whose last line, when not empty, the next bar shows; default none.
    #[serde(default)]
    pub bar_after: Vec<u8>,
    pub width: TooltipWidth,
    /// Added to the width W for the root; default 0.
    #[serde(default)]
    pub root_extra: i32,
    /// Added to the width W for the images in `backs`; default 0.
    #[serde(default)]
    pub back_extra: i32,
    /// The back images, at most 8, as wide as W + `back_extra` and as high as the box; default none.
    #[serde(default)]
    pub backs: Vec<String>,
    /// Added to the last used line's bottom for the height; default 3.
    #[serde(default = "section_bottom")]
    pub bottom: i32,
    /// IWN-058A: the second box with the worn item; default none.
    #[serde(default)]
    pub compare: Option<TooltipCompare>,
}

/// IWN-058 (Q-2596): `tooltip.sections.header`. The texts take the rows with the same `to`; `durability_bar` is a
/// progress control and `icon` an image.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct TooltipHeader {
    pub heading: Option<String>,
    pub name: Option<String>,
    pub grade: Option<String>,
    pub kind: Option<String>,
    pub durability: Option<String>,
    pub durability_bar: Option<String>,
    pub icon: Option<String>,
}

impl TooltipHeader {
    /// The header's fields by name, in declaration order.
    pub fn fields(&self) -> [(&'static str, Option<&str>); 7] {
        [
            ("heading", self.heading.as_deref()),
            ("name", self.name.as_deref()),
            ("grade", self.grade.as_deref()),
            ("kind", self.kind.as_deref()),
            ("durability", self.durability.as_deref()),
            ("durability_bar", self.durability_bar.as_deref()),
            ("icon", self.icon.as_deref()),
        ]
    }
}

/// IWN-058 (Q-2596): `tooltip.sections.width`: W is `narrow`, or `wide` when a line's text is longer than `chars`
/// characters, and at least the longest line's measured width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct TooltipWidth {
    pub narrow: i32,
    pub wide: i32,
    pub chars: u32,
}

/// IWN-058A (Q-2596): `tooltip.sections.compare`. `key` is an INP-031 key name (default `ctrl`), `heading` the string
/// ID the second box's `heading` shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TooltipCompare {
    #[serde(default = "compare_key")]
    pub key: String,
    pub heading: String,
}

fn section_bottom() -> i32 {
    3
}

fn compare_key() -> String {
    COMPARE_KEY.into()
}

/// IWN-058A (Q-2596): a key name `compare.key` takes: an INP-031 key code, or a modifier name in any case (so the
/// default `ctrl` is `Ctrl`, either side).
pub fn compare_key_name(name: &str) -> bool {
    super::controls::is_key_code(name)
        || ["Shift", "Ctrl", "Alt", "Meta"]
            .iter()
            .any(|modifier| modifier.eq_ignore_ascii_case(name))
        || super::controls::Modifier::parse(name).is_some()
}

impl TooltipSections {
    /// IWN-058: the profile's sections, or none when `tooltip.sections` is absent.
    pub fn from_profile(profile: &Profile) -> Option<Self> {
        read(profile, TOOLTIP_SECTIONS)
    }

    fn schema() -> V {
        let path = V::string(255);
        let paths = |min, max| V::list(path.clone(), min, max);
        let images = u32::from(TOOLTIP_SECTION_COUNT);
        let header = [
            "heading",
            "name",
            "grade",
            "kind",
            "durability",
            "durability_bar",
            "icon",
        ]
        .map(|name| (name, path.clone()));
        let px = V::int(0, i64::from(i32::MAX));
        optional(record(
            &[
                ("lines", paths(1, TOOLTIP_SECTION_LINES as u32)),
                (
                    "width",
                    record(
                        &[
                            ("narrow", px.clone()),
                            ("wide", px),
                            ("chars", V::int(0, i64::from(u16::MAX))),
                        ],
                        &[],
                    ),
                ),
            ],
            &[
                ("header", record(&[], &header)),
                ("bars", paths(0, images)),
                (
                    "bar_after",
                    V::list(rows::section_number(), 0, u32::from(TOOLTIP_SECTION_COUNT)),
                ),
                ("root_extra", I32),
                ("back_extra", I32),
                ("backs", paths(0, images)),
                ("bottom", I32),
                (
                    "compare",
                    record(&[("heading", V::StringId)], &[("key", V::string(32))]),
                ),
            ],
        ))
    }

    /// Every control path the sections bind, with its kind: header texts, the durability bar (a progress control),
    /// the icon, lines (texts), bars and backs (images).
    pub fn controls(&self) -> Vec<(&str, SectionControl)> {
        let header = self.header.fields().into_iter().filter_map(|(field, path)| {
            let kind = match field {
                "durability_bar" => SectionControl::Progress,
                "icon" => SectionControl::Image,
                _ => SectionControl::Text,
            };
            Some((path?, kind))
        });
        header
            .chain(
                self.lines
                    .iter()
                    .map(|path| (path.as_str(), SectionControl::Text)),
            )
            .chain(
                self.bars
                    .iter()
                    .chain(&self.backs)
                    .map(|path| (path.as_str(), SectionControl::Image)),
            )
            .collect()
    }

    /// IWN-058 and IWN-058A: every path names a control and none is listed twice within `lines`, `bars` or `backs`;
    /// `compare.key` is a key name; and every row of `tooltip.lines` without `to` names a section, `extras` rows too.
    fn validate(&self, rows: &Rows, problems: &mut Vec<Problem>) {
        let path = |value: &str| !value.trim().is_empty() && valid_control_path(value);
        for (field, value) in self.header.fields() {
            if value.is_some_and(|value| !path(value)) {
                invalid(
                    problems,
                    &format!("{TOOLTIP_SECTIONS}.header.{field}"),
                    "invalid control path",
                );
            }
        }
        for (name, list) in [
            ("lines", &self.lines),
            ("bars", &self.bars),
            ("backs", &self.backs),
        ] {
            let mut seen = BTreeSet::new();
            for (index, entry) in list.iter().enumerate() {
                if !path(entry) || !seen.insert(entry.to_ascii_lowercase()) {
                    invalid(
                        problems,
                        &format!("{TOOLTIP_SECTIONS}.{name}[{index}]"),
                        "invalid or repeated control path",
                    );
                }
            }
        }
        if let Some(compare) = &self.compare
            && !compare_key_name(&compare.key)
        {
            invalid(
                problems,
                &format!("{TOOLTIP_SECTIONS}.compare.key"),
                format!("unknown key name {:?}", compare.key),
            );
        }
        for (index, row) in rows.tooltip_lines.iter().enumerate() {
            if row.to.is_none() && row.section.is_none() {
                invalid(
                    problems,
                    &format!("tooltip.lines[{index}].section"),
                    format!(
                        "with {TOOLTIP_SECTIONS} a row without `to` needs a section from 1 to {TOOLTIP_SECTION_COUNT}"
                    ),
                );
            }
        }
    }
}

/// IWN-058 (Q-2596): the kind of control a `tooltip.sections` path is bound as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionControl {
    Text,
    Image,
    Progress,
}

/// `iwn.preview`'s record with `light` as its light: positive `fit` and `fit_form`, any `pitch` and `turn`, and the
/// optional `filter`.
fn preview_type(light: V) -> V {
    let positive = V::float(f64::from(f32::from_bits(1)), f32::MAX.into());
    let degrees = V::float(f32::MIN.into(), f32::MAX.into());
    record(
        &[
            ("fit", positive.clone()),
            ("fit_form", positive),
            ("pitch", degrees.clone()),
            ("turn", degrees),
            ("light", light),
        ],
        // Q-2030: profiles written before the key keep the default.
        &[("filter", V::enumeration(&PreviewFilter::NAMES))],
    )
}

/// FAM-032A (Q-2567): `fam.preview`'s type, declared in the familiar pages' file: `iwn.preview`'s keys and checks, the
/// light with two more optional keys, `by_height` and `support`; unset by default.
pub(super) fn familiar_preview_type() -> V {
    optional(preview_type(preview_light_with(&[
        ("by_height", V::float(f32::MIN.into(), f32::MAX.into())),
        ("support", V::Bool),
    ])))
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    register_scalars(schema)?;
    schema.register(Entry::constant(
        "iwn.preview",
        preview_type(preview_light_type()),
        ProfileValue::Record(BTreeMap::from([
            ("fit".into(), 1.15.into()),
            ("fit_form".into(), 1.5.into()),
            ("pitch".into(), 11.31.into()),
            ("turn".into(), (-20.0).into()),
            ("filter".into(), "point".into()),
            (
                "light".into(),
                ProfileValue::Record(BTreeMap::from([
                    ("position".into(), vec![0.0, 2.0, 10.0].into()),
                    ("colour".into(), 0xFFDC_FFDC_i64.into()),
                    ("attenuation".into(), 0.5.into()),
                    ("range".into(), 100.0.into()),
                ])),
            ),
        ])),
        "Orthographic framing and point light for the inventory model.",
    ))?;
    let cursor_names: Vec<_> = CursorState::LAYOUT_IDS
        .into_iter()
        .map(|(name, _)| name)
        .chain([CursorState::SkillPicked.as_str()])
        .collect();
    for (key, state) in [
        ("iwn.cursor_repair", CursorState::Repair),
        ("iwn.cursor_repairing", CursorState::Repairing),
    ] {
        schema.register(Entry::binding(
            key,
            V::enumeration(&cursor_names),
            state.as_str(),
            "Cursor state for repair mode.",
        ))?;
    }
    let windows = |max| array(symbol(64), max);
    for (key, ty, default) in [
        (
            "iwn.windows",
            map(
                symbol(64),
                record(
                    &[],
                    &[
                        ("ids", map(V::string(255), V::string(255), MAX_BINDINGS)),
                        ("search", array(V::string(255), MAX_BINDINGS)),
                    ],
                ),
                crate::value::MAX_LIST_ITEMS,
            ),
            ProfileValue::Record(BTreeMap::new()),
        ),
        (
            "iwn.icon_uv",
            V::list(FRACTION, 4, 4),
            vec![0.0, 0.0, 1.0, 1.0].into(),
        ),
        (
            "iwn.hand_cell",
            map(symbol(64), CellRole::schema(), 32),
            ProfileValue::Record(BTreeMap::new()),
        ),
        ("iwn.icon_missing", optional(V::asset_id()), ProfileValue::Unset),
        (
            "iwn.trade.money_start",
            optional(u64_value()),
            ProfileValue::Unset,
        ),
        ("iwn.trade.money_above", optional(I32), ProfileValue::Unset),
        // IWN-070A (Q-2499): the picture over a storage search's marked icons.
        ("iwn.found.frames", array(V::asset_id(), 32), EMPTY),
        ("iwn.found.frame_time", seconds(), 0.1.into()),
        (
            "iwn.found.uv",
            V::list(FRACTION, 4, 4),
            vec![0.0, 0.0, 1.0, 1.0].into(),
        ),
        ("iwn.found.tint", U32, 0x46FF_FF80_i64.into()),
        ("iwn.page_keys.prev", array(V::string(32), 4), EMPTY),
        ("iwn.page_keys.next", array(V::string(32), 4), EMPTY),
        ("iwn.loot.offset", V::list(I32, 2, 2), vec![0_i64, 0].into()),
        ("iwn.loot.money_icon_item", optional(U32), ProfileValue::Unset),
        (
            "iwn.loot.client_range",
            V::Float { min: 0.0, max: 100.0 },
            0.0.into(),
        ),
        ("iwn.trade.money_icon_item", optional(U32), ProfileValue::Unset),
        ("iwn.repair.no_money_colour", optional(U32), ProfileValue::Unset),
        (
            "iwn.money_lines.reasons",
            array(V::enumeration(INVENTORY_REASONS), 16),
            EMPTY,
        ),
        ("iwn.inventory.blocked_by", windows(16), vec!["trade"].into()),
        (
            "iwn.inventory.close_only_with",
            windows(16),
            vec!["shop", "storage"].into(),
        ),
        ("iwn.inventory.with_windows", windows(16), EMPTY),
        ("iwn.inventory.closes", windows(16), EMPTY),
        // IWN-021A (Q-2538): the text and title of the box the inventory's search button posts; unset is empty.
        (
            "iwn.inventory.search_text",
            optional(V::StringId),
            ProfileValue::Unset,
        ),
        (
            "iwn.inventory.search_title",
            optional(V::StringId),
            ProfileValue::Unset,
        ),
        (
            "iwn.trade.blocks",
            windows(16),
            vec!["inventory", "skills"].into(),
        ),
        ("iwn.shop.sell_confirm", CONDITION, "false".into()),
        (
            SHOP_TITLES,
            array(
                record(
                    &[("control", V::string(255))],
                    &[("shops", array(V::list(U32, 2, 2), 16))],
                ),
                8,
            ),
            EMPTY,
        ),
        (SHOP_BASKET, ShopBasket::schema(), ProfileValue::Unset),
        (
            "iwn.hotkey.accept",
            CONDITION,
            "stack_max > 1 | use_skill != null".into(),
        ),
        ("tooltip.money_items", array(U32, 8), EMPTY),
        (TOOLTIP_SECTIONS, TooltipSections::schema(), ProfileValue::Unset),
        (TRADE_LOG, TradeLog::schema(), ProfileValue::Unset),
        (
            "tooltip.body_limit",
            optional(record(
                &[("priced", V::int(1, 40)), ("plain", V::int(1, 40))],
                &[],
            )),
            ProfileValue::Unset,
        ),
        (
            "hotkeys.item_mode",
            V::enumeration(&["item", "use_skill"]),
            "item".into(),
        ),
        (
            "hotkeys.count_mode",
            V::enumeration(&["total", "first"]),
            "total".into(),
        ),
        (
            "hotkeys.recheck",
            V::enumeration(&["every_change", "move_reply"]),
            "every_change".into(),
        ),
    ] {
        schema.register(Entry::binding(key, ty, default, &key.replace(['.', '_'], " ")))?;
    }
    rows::register(schema)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct WindowBindings {
    pub ids: BTreeMap<String, String>,
    pub search: Option<Vec<String>>,
}

impl WindowBindings {
    pub fn has_id(&self, canonical: &str) -> bool {
        self.ids.keys().any(|key| key.eq_ignore_ascii_case(canonical))
    }

    pub fn id<'a>(&'a self, canonical: &'a str) -> &'a str {
        self.ids
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(canonical))
            .map_or(canonical, |(_, value)| value)
    }
}

pub fn window_bindings(profile: &Profile) -> BTreeMap<String, WindowBindings> {
    read(profile, "iwn.windows").unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct TooltipBodyLimit {
    pub priced: u8,
    pub plain: u8,
}

macro_rules! choice {
    ($ty:ident, $default:ident, $($other:ident),+) => {
        #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $ty { #[default] $default, $($other),+ }
    };
}
choice!(ItemMode, Item, UseSkill);
choice!(CountMode, Total, First);
choice!(Recheck, EveryChange, MoveReply);

#[derive(Debug, Clone, PartialEq)]
pub struct Options<'a> {
    pub cursor_repair: CursorState,
    pub cursor_repairing: CursorState,
    pub icon_uv: [f32; 4],
    pub hand_cell: BTreeMap<String, CellRole>,
    pub icon_missing: Option<&'a str>,
    pub trade_money_start: Option<u64>,
    pub trade_money_above: Option<i32>,
    pub loot_offset: [i32; 2],
    pub loot_money_icon_item: Option<u32>,
    pub trade_money_icon_item: Option<u32>,
    pub repair_no_money_colour: u32,
    /// The `InventoryUpdate` reasons whose money change prints a line (IWN-097, Q-1932).
    pub money_line_reasons: Vec<String>,
    pub inventory_blocked_by: Vec<String>,
    pub inventory_close_only_with: Vec<String>,
    pub inventory_with_windows: Vec<String>,
    /// Windows hidden when the inventory opens (IWN-020, Q-1583).
    pub inventory_closes: Vec<String>,
    pub trade_blocks: Vec<String>,
    pub tooltip_body_limit: Option<TooltipBodyLimit>,
    pub tooltip_money_items: Vec<u32>,
    pub hotkey_item_mode: ItemMode,
    pub hotkey_count_mode: CountMode,
    pub hotkey_recheck: Recheck,
    pub shop_sell_confirm: &'a str,
    pub hotkey_accept: &'a str,
}

impl<'a> Options<'a> {
    pub fn from_profile(profile: &'a Profile) -> Self {
        Self {
            cursor_repair: profile
                .str("iwn.cursor_repair")
                .and_then(CursorState::from_name)
                .unwrap_or(CursorState::Repair),
            cursor_repairing: profile
                .str("iwn.cursor_repairing")
                .and_then(CursorState::from_name)
                .unwrap_or(CursorState::Repairing),
            icon_uv: read(profile, "iwn.icon_uv").unwrap_or([0.0, 0.0, 1.0, 1.0]),
            hand_cell: read(profile, "iwn.hand_cell").unwrap_or_default(),
            icon_missing: profile.str("iwn.icon_missing"),
            trade_money_start: read::<Amount>(profile, "iwn.trade.money_start").and_then(|amount| amount.0),
            trade_money_above: read(profile, "iwn.trade.money_above"),
            loot_offset: read(profile, "iwn.loot.offset").unwrap_or_default(),
            loot_money_icon_item: read(profile, "iwn.loot.money_icon_item"),
            trade_money_icon_item: read(profile, "iwn.trade.money_icon_item"),
            repair_no_money_colour: read(profile, "iwn.repair.no_money_colour")
                .or_else(|| read(profile, "iwn.fail_colour"))
                .unwrap_or(FAILURE),
            money_line_reasons: read(profile, "iwn.money_lines.reasons").unwrap_or_default(),
            inventory_blocked_by: read(profile, "iwn.inventory.blocked_by")
                .unwrap_or_else(|| vec!["trade".into()]),
            inventory_close_only_with: read(profile, "iwn.inventory.close_only_with")
                .unwrap_or_else(|| vec!["shop".into(), "storage".into()]),
            inventory_with_windows: read(profile, "iwn.inventory.with_windows").unwrap_or_default(),
            inventory_closes: read(profile, "iwn.inventory.closes").unwrap_or_default(),
            trade_blocks: read(profile, "iwn.trade.blocks")
                .unwrap_or_else(|| vec!["inventory".into(), "skills".into()]),
            tooltip_body_limit: read(profile, "tooltip.body_limit"),
            tooltip_money_items: read(profile, "tooltip.money_items").unwrap_or_default(),
            hotkey_item_mode: read(profile, "hotkeys.item_mode").unwrap_or_default(),
            hotkey_count_mode: read(profile, "hotkeys.count_mode").unwrap_or_default(),
            hotkey_recheck: read(profile, "hotkeys.recheck").unwrap_or_default(),
            shop_sell_confirm: profile.str("iwn.shop.sell_confirm").unwrap_or("false"),
            hotkey_accept: profile
                .str("iwn.hotkey.accept")
                .unwrap_or("stack_max > 1 | use_skill != null"),
        }
    }
}

fn invalid(problems: &mut Vec<Problem>, key: &str, message: impl Into<String>) {
    problems.push(crate::engine::front::key_error(FILE, key, message.into()));
}

pub(crate) fn validate(
    profile: &Profile,
    source: &dyn ProfileSource,
    problems: &mut Vec<Problem>,
) -> Conditions {
    for key in ["iwn.page_keys.prev", "iwn.page_keys.next"] {
        for name in read::<Vec<String>>(profile, key).into_iter().flatten() {
            if !super::controls::is_key_code(&name) {
                invalid(problems, key, format!("unknown key name {name:?}"));
            }
        }
    }
    for (window, binding) in window_bindings(profile) {
        let mut seen = BTreeSet::new();
        for (key, value) in binding.ids {
            if key.is_empty()
                || !valid_control_path(&key)
                || !valid_control_path(&value)
                || !seen.insert(key.to_ascii_lowercase())
            {
                invalid(
                    problems,
                    &format!("iwn.windows.{window}.ids.{key}"),
                    "invalid or repeated control path",
                );
            }
        }
        if let Some(path) = binding.search {
            for (index, id) in path.iter().enumerate() {
                if !valid_control_path(id) {
                    invalid(
                        problems,
                        &format!("iwn.windows.{window}.search[{index}]"),
                        "invalid group path",
                    );
                }
            }
        }
    }
    let options = Options::from_profile(profile);
    if profile
        .get("iwn.trade.money_start")
        .is_some_and(|v| *v != ProfileValue::Unset)
        && options.trade_money_start.is_none()
    {
        invalid(
            problems,
            "iwn.trade.money_start",
            "expected an unsigned 64-bit amount",
        );
    }
    if let Some(id) = options.icon_missing {
        profile_fields::check_asset(source, FILE, "iwn.icon_missing", id, "texture", problems);
    }
    if profile.structured_file(FILE).is_some() {
        // IWN-022 (Q-2606): the bag question's text is required while the question is on.
        let bag_confirm = profile.bool("iwn.inventory.bag_confirm").unwrap_or(false);
        strings::validate(source, bag_confirm, problems);
    }
    if let Some(basket) = ShopBasket::from_profile(profile) {
        basket.validate(problems);
    }
    let rows = Rows::from_profile(profile);
    rows::validate(&rows, problems);
    if let Some(sections) = TooltipSections::from_profile(profile) {
        sections.validate(&rows, problems);
    }
    if let Some(log) = TradeLog::from_profile(profile) {
        log.validate(problems);
    }
    conditions::validate(profile, source, &options, &rows, problems)
}
