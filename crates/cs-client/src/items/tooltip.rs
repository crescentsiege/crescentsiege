//! Item and repair tooltips (IWN-050 to IWN-057).

mod layout;
pub(crate) mod source;

use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

use cs_formats::{
    strings::{
        StringId,
        format::{Formatter, Value as Argument},
    },
    table::{Value as Column, ids::is_valid_string_id},
};
use cs_profile::{
    Profile, ProfileValue,
    engine::items_ui::{
        Align, ColourRule, ItemString, Options, Rows, Settings, TooltipBodyLimit, TooltipLine,
    },
    items::condition::{Context, Value},
};
use cs_script::{ScriptHost, Value as RuleValue, View as RuleView};
use cs_ui::{
    input::CursorPosition,
    text::TextMetrics,
    windows::{WindowId, WindowManager},
};
use cs_world::items::{ItemValue, ItemView};

use crate::{
    hud::Text,
    session::{
        m13::{SealMode, SealRecord},
        messages::{ItemInst, Pos},
    },
};

use super::{
    Windows,
    status::{PlayerValues, Presentation, Status, argument_value, holds},
};

pub(crate) use source::Carried;
use source::Hovered;
const WHITE: u32 = 0xffff_ffff;
const LINE_COUNT: usize = 40;
const EXTRA_LIMIT: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Inventory,
    ShopBuy,
    ShopSell,
    Storage,
    Trade,
    Loot,
    Service,
    Hotkey,
    View,
    Stall,
    StallBoard,
    Mall,
    Showcase,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Inventory => "inventory",
            Self::ShopBuy => "shop_buy",
            Self::ShopSell => "shop_sell",
            Self::Storage => "storage",
            Self::Trade => "trade",
            Self::Loot => "loot",
            Self::Service => "service",
            Self::Hotkey => "hotkey",
            Self::View => "view",
            Self::Stall => "stall",
            Self::StallBoard => "stall_board",
            Self::Mall => "mall",
            Self::Showcase => "showcase",
        }
    }

    fn priced(self) -> bool {
        matches!(
            self,
            Self::ShopBuy | Self::ShopSell | Self::Stall | Self::StallBoard | Self::Mall
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Item<'a> {
    pub number: u32,
    pub view: Option<ItemView<'a>>,
    pub instance: Option<&'a ItemInst>,
    pub count: Option<u64>,
}

impl Item<'_> {
    pub(super) fn max_durability(self) -> u32 {
        self.view
            .and_then(|item| item.get("durability_max"))
            .and_then(|value| value.as_u32())
            .unwrap_or(0)
    }

    fn price(self) -> u64 {
        match self.view.and_then(|view| view.get("price")) {
            Some(ItemValue::UInt(price)) => price,
            _ => 0,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct WindowFields<'a> {
    pub shop: Option<u32>,
    pub currency: Option<u8>,
    pub tax_percent: Option<i16>,
    pub price_percent: Option<u16>,
    pub buy_price: Option<u64>,
    pub sell_price: Option<u64>,
    pub repair_price: Option<u64>,
    pub stall_price: Option<u64>,
    pub mall_price: Option<u64>,
    pub mall_count: Option<u32>,
    pub mall_left: Option<u32>,
    pub expires_minutes: Option<u32>,
    pub sealed_name: Option<&'a str>,
    pub sealed_level: Option<u16>,
    pub sealed_progress: Option<u32>,
    pub sealed_race: Option<u16>,
    pub sealed_class: Option<u16>,
}

impl WindowFields<'_> {
    fn raw(&self, field: &str) -> Option<Argument<'_>> {
        let amount = match field {
            "shop" => u64::from(self.shop?),
            "currency" => u64::from(self.currency?),
            "tax_percent" => return Some(Argument::Int(i64::from(self.tax_percent?))),
            "price_percent" => u64::from(self.price_percent?),
            "buy_price" => self.buy_price?,
            "sell_price" => self.sell_price?,
            "repair_price" => self.repair_price?,
            "stall_price" => self.stall_price?,
            "mall_price" => self.mall_price?,
            "mall_count" => u64::from(self.mall_count?),
            "mall_left" => u64::from(self.mall_left?),
            "sealed_name" => return Some(Argument::Text(self.sealed_name?)),
            "sealed_level" => u64::from(self.sealed_level?),
            "sealed_progress" => u64::from(self.sealed_progress?),
            "sealed_race" => u64::from(self.sealed_race?),
            "sealed_class" => u64::from(self.sealed_class?),
            _ => return None,
        };
        Some(Argument::UInt(amount))
    }
}

pub(super) struct RuleContext<'a> {
    pub kind: Kind,
    pub worn: bool,
    pub pos: Option<Pos>,
    pub player: RulePlayer<'a>,
    pub window: &'a WindowFields<'a>,
}

pub(super) struct RulePlayer<'a> {
    pub name: &'a str,
    pub values: &'a PlayerValues<'a>,
    pub equipment: BTreeMap<&'a str, Item<'a>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum RuleArgument {
    Text(String),
    Number(f64),
    Integer(i64),
}

impl RuleArgument {
    fn value(&self) -> Argument<'_> {
        match self {
            Self::Text(text) => Argument::Text(text),
            Self::Number(number) => Argument::Float(*number),
            Self::Integer(integer) => Argument::Int(*integer),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ExtraLine {
    pub text: StringId,
    pub args: BTreeMap<String, RuleArgument>,
    pub colour: u32,
    pub style: String,
    pub align: Align,
}

const EXTRA_RULE: &str = "tooltip_extra";

/// The window-supplied `ctx` fields of IWN-051, by the names [WindowFields::raw] answers.
const CONTEXT_FIELDS: [&str; 16] = [
    "shop",
    "currency",
    "tax_percent",
    "price_percent",
    "buy_price",
    "sell_price",
    "repair_price",
    "stall_price",
    "mall_price",
    "mall_count",
    "mall_left",
    "sealed_name",
    "sealed_level",
    "sealed_progress",
    "sealed_race",
    "sealed_class",
];

/// IWN-051's `tooltip_extra` results for the hovered item, by row `part`. The tooltip is rebuilt every
/// frame (IWN-050), so the hook runs again only when its item or context inputs, or the host, change.
#[derive(Debug, Default)]
pub(super) struct ExtraCache {
    host: usize,
    inputs: Option<[RuleValue; 2]>,
    lines: BTreeMap<String, Vec<ExtraLine>>,
    warned: bool,
}

/// One frame's `tooltip_extra` calls through the client rule host (MAP-410). With no host,
/// no scripted hook, or a hook disabled after failures, rows get the default: no lines.
pub(super) struct ExtraRule<'a> {
    host: Option<&'a Mutex<ScriptHost>>,
    cache: &'a mut ExtraCache,
    checked: bool,
}

impl<'a> ExtraRule<'a> {
    pub(super) fn new(host: Option<&'a Mutex<ScriptHost>>, cache: &'a mut ExtraCache) -> Self {
        Self {
            host,
            cache,
            checked: false,
        }
    }

    /// The lines `tooltip_extra(item, ctx, part)` returns for one `rule = true` row. A call that fails or
    /// returns a bad shape logs and yields no lines; its empty result is cached like any other.
    pub(super) fn tooltip_extra(
        &mut self,
        item: Item<'_>,
        ctx: &RuleContext<'_>,
        part: &str,
    ) -> Vec<ExtraLine> {
        let Some(mutex) = self.host else {
            return Vec::new();
        };
        let Ok(mut host) = mutex.lock() else {
            return Vec::new();
        };
        if !host.is_scripted(EXTRA_RULE) || host.is_disabled(EXTRA_RULE) {
            return Vec::new();
        }
        if !self.checked {
            // Every rule row of one tooltip shares the item and context, so compare them once a frame.
            self.checked = true;
            let address = std::ptr::from_ref(mutex).addr();
            let inputs = [item_rule_value(item, ctx.player.values), context_rule_value(ctx)];
            if self.cache.host != address || self.cache.inputs.as_ref() != Some(&inputs) {
                self.cache.host = address;
                self.cache.inputs = Some(inputs);
                self.cache.lines.clear();
            }
        }
        if let Some(lines) = self.cache.lines.get(part) {
            return lines.clone();
        }
        let Some([item, ctx]) = self.cache.inputs.clone() else {
            return Vec::new();
        };
        let lines = match host.call(EXTRA_RULE, &[item, ctx, RuleValue::str(part)]) {
            // A script failure is logged by the host, which answers with the default (no lines).
            Ok(output) => extra_lines(&output).unwrap_or_else(|| {
                self.warn(part, "returned a line the tooltip cannot use");
                Vec::new()
            }),
            Err(error) => {
                self.warn(part, &error.to_string());
                Vec::new()
            }
        };
        self.cache.lines.insert(part.to_owned(), lines.clone());
        lines
    }

    fn warn(&mut self, part: &str, problem: &str) {
        if std::mem::replace(&mut self.cache.warned, true) {
            tracing::debug!(rule = EXTRA_RULE, part, problem, "tooltip rule gave no lines");
        } else {
            tracing::warn!(rule = EXTRA_RULE, part, problem, "tooltip rule gave no lines");
        }
    }
}

/// IWN-051's `item` input: the ITM-027 view with the ISV-042 instance fields when available.
fn item_rule_value(item: Item<'_>, player: &PlayerValues<'_>) -> RuleValue {
    use crate::skills::window::rules::item_field;
    let columns = item
        .view
        .into_iter()
        .flat_map(ItemView::columns)
        .filter_map(|(name, value)| Some((name, item_field(value)?)));
    let mut fields: Vec<(&str, RuleValue)> = columns.collect();
    fields.push(("id", RuleValue::Int(item.number.into())));
    if let Some(count) = item.count.and_then(|count| i64::try_from(count).ok()) {
        fields.push(("count", RuleValue::Int(count)));
    }
    if let Some(instance) = item.instance {
        let props = instance.props.iter().filter_map(|prop| {
            let row = player.table("item_props")?.get(u32::from(prop.id))?;
            let Some(Column::Str(key)) = row.get("key") else {
                return None;
            };
            Some((key, RuleValue::Int(prop.value.into())))
        });
        fields.extend([
            ("durability", RuleValue::Int(instance.durability.into())),
            ("state", RuleValue::Int(instance.state.into())),
            ("props", RuleValue::map(props)),
        ]);
    }
    RuleValue::View(RuleView::new(fields))
}

/// IWN-051's read-only `ctx` input.
fn context_rule_value(ctx: &RuleContext<'_>) -> RuleValue {
    let pos = ctx.pos.map_or(RuleValue::Nil, |pos| {
        RuleValue::View(RuleView::new([
            ("area", RuleValue::Int(pos.area.into())),
            ("index", RuleValue::Int(pos.index.into())),
        ]))
    });
    let window = CONTEXT_FIELDS.into_iter().filter_map(|name| {
        let value = match ctx.window.raw(name)? {
            Argument::Text(text) => RuleValue::str(text),
            Argument::Int(number) => RuleValue::Int(number),
            Argument::UInt(number) => RuleValue::Int(i64::try_from(number).ok()?),
            _ => return None,
        };
        Some((name, value))
    });
    RuleValue::View(RuleView::new(
        [
            ("kind", RuleValue::enum_name(ctx.kind.name())),
            ("worn", RuleValue::Bool(ctx.worn)),
            ("pos", pos),
            ("player", player_rule_value(&ctx.player)),
        ]
        .into_iter()
        .chain(window),
    ))
}

/// The viewer's WLD-110 fields the client knows: `stats` by key as the `player.stat.<key>` placeholder
/// shows them, `base_stats` without the bonus part, and `equipment` by slot key.
fn player_rule_value(player: &RulePlayer<'_>) -> RuleValue {
    let values = player.values;
    let character = values.character;
    let summary = &character.summary;
    let keys: Vec<&str> = values
        .table("stats")
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| match row.get("key") {
            Some(Column::Str(key)) => Some(key),
            _ => None,
        })
        .collect();
    let stats = keys.iter().map(|&key| (key, RuleValue::Int(values.stat(key))));
    let base_stats = keys
        .iter()
        .map(|&key| (key, RuleValue::Int(values.stat(&format!("{key}.base")))));
    let equipment = player
        .equipment
        .iter()
        .map(|(&slot, &item)| (slot, item_rule_value(item, values)));
    RuleValue::View(RuleView::new([
        ("name", RuleValue::str(player.name)),
        ("kind", RuleValue::enum_name("player")),
        ("level", RuleValue::Int(summary.level.into())),
        ("nation", RuleValue::Int(summary.nation.into())),
        ("race", RuleValue::Int(summary.race.into())),
        ("class", RuleValue::Int(summary.class.into())),
        ("hp", RuleValue::Int(character.hp.into())),
        ("hp_max", RuleValue::Int(character.hp_max.into())),
        ("mp", RuleValue::Int(character.mp.into())),
        ("mp_max", RuleValue::Int(character.mp_max.into())),
        ("stats", RuleValue::map(stats)),
        ("base_stats", RuleValue::map(base_stats)),
        ("equipment", RuleValue::map(equipment)),
    ]))
}

/// IWN-051's `list<{ text, args?, colour, style, align }>`, or none when any line has another shape.
fn extra_lines(output: &RuleValue) -> Option<Vec<ExtraLine>> {
    let RuleValue::List(lines) = output else {
        return None;
    };
    lines
        .iter()
        .map(|line| {
            let args = match line.field("args") {
                None | Some(RuleValue::Nil) => BTreeMap::new(),
                Some(RuleValue::Map(args) | RuleValue::Record(args)) => args
                    .into_iter()
                    .map(|(name, value)| {
                        let value = match value {
                            RuleValue::Int(number) => RuleArgument::Integer(number),
                            RuleValue::Real(number) => RuleArgument::Number(number),
                            RuleValue::Str(text) => RuleArgument::Text(text),
                            _ => return None,
                        };
                        Some((name, value))
                    })
                    .collect::<Option<_>>()?,
                Some(_) => return None,
            };
            Some(ExtraLine {
                text: line.field("text")?.as_str()?.parse().ok()?,
                args,
                colour: u32::try_from(line.field("colour")?.as_int()?).ok()?,
                style: line.field("style")?.as_str()?.to_owned(),
                align: match line.field("align")?.as_str()? {
                    "left" => Align::Left,
                    "centre" => Align::Centre,
                    _ => return None,
                },
            })
        })
        .collect()
}

/// FAM-011: the record whose rows an item's tooltip gets: the item's `familiar` column is `familiar` and its serial
/// has a record (the hovered item's own, whichever familiar is summoned).
fn familiar_record<'a>(
    item: Item<'_>,
    records: &'a BTreeMap<u64, crate::session::m13::FamiliarRecord>,
) -> Option<&'a crate::session::m13::FamiliarRecord> {
    matches!(
        item.view.and_then(|view| view.get("familiar")),
        Some(ItemValue::Enum { name: "familiar", .. })
    )
    .then(|| records.get(&item.instance?.serial))
    .flatten()
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Line {
    pub text: String,
    pub colour: u32,
    pub style: String,
    pub align: Align,
}

pub(crate) struct HoverFrame<'a> {
    pub data: source::Data<'a>,
    pub player: &'a PlayerValues<'a>,
    pub familiar_records: &'a BTreeMap<u64, crate::session::m13::FamiliarRecord>,
    pub cursor: Option<CursorPosition>,
    pub view_items: [Option<(WindowId, &'a ItemInst)>; 2],
    pub merchant: Option<(WindowId, &'a crate::m13::merchant_ui::Hovered)>,
    pub shop_page: u8,
    pub seals: &'a HashMap<u64, SealRecord>,
    pub inventory: &'a super::inventory::Inventory,
    /// The client rule host whose `tooltip_extra` fills `rule = true` rows (IWN-051).
    pub rules: Option<&'a Mutex<ScriptHost>>,
}

#[derive(Debug)]
pub struct Tooltip {
    pub(crate) carried: Carried,
    sources: source::Sources,
    layout: layout::Layout,
    formats: BTreeMap<String, Formatter>,
    limit: Option<TooltipBodyLimit>,
    money_items: Vec<u32>,
    repair_cannot: Option<cs_profile::items::condition::Condition>,
    extra: ExtraCache,
}

impl Tooltip {
    pub(crate) fn new(profile: &Profile) -> Self {
        let options = Options::from_profile(profile);
        Self {
            carried: Carried::default(),
            sources: source::Sources::default(),
            layout: layout::Layout::default(),
            formats: BTreeMap::new(),
            limit: options.tooltip_body_limit,
            money_items: options.tooltip_money_items,
            extra: ExtraCache::default(),
            // Engine #9 validates this shared ISV-150 key. Use the same predicate evaluator
            // here while the shared repair-rule adapter is still pending.
            repair_cannot: profile.str("repair.cannot_when").and_then(|condition| {
                profile.item_conditions().get(condition).cloned().or_else(|| {
                    use cs_profile::items::condition::{Condition, FieldKind};
                    Condition::parse(condition, |field| {
                        if field == "flags" {
                            return Some(FieldKind::Flags);
                        }
                        let column = ["items", "item_variants"]
                            .into_iter()
                            .find_map(|table| profile.tables().schema(table)?.column(field));
                        if column.is_some_and(|column| {
                            matches!(column.ty.item(), cs_formats::table::ScalarType::Bool)
                        }) {
                            return Some(FieldKind::Bool);
                        }
                        Some(FieldKind::Value)
                    })
                    .ok()
                })
            }),
        }
    }

    pub(super) fn observe(&mut self, message: &crate::session::messages::ServerMessage) {
        self.sources.observe(&mut self.carried, message);
    }

    /// Whether the inventory copy (IWN-003) has arrived, so that [Self::carried] is the own player's.
    pub(crate) fn inventory_received(&self) -> bool {
        self.sources.inventory_received()
    }

    pub(super) fn hide(windows: &Windows, ui: &mut WindowManager) {
        for name in [layout::INFO, layout::REPAIR] {
            if let Some(id) = windows.id(name) {
                ui.hide_immediately(id);
            }
        }
    }

    pub(crate) fn present(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        metrics: &mut impl TextMetrics,
        presentation: Presentation<'_>,
        hover: HoverFrame<'_>,
    ) {
        let Presentation { rows, settings, text } = presentation;
        let HoverFrame {
            data,
            player,
            familiar_records,
            cursor,
            view_items,
            merchant,
            shop_page,
            seals,
            inventory,
            rules,
        } = hover;
        use cs_formats::layout::WindowStyle;
        let Some(point) = cursor.filter(|_| ui.dragged_window().is_none()) else {
            return Self::hide(windows, ui);
        };
        let under_pointer = ui
            .focused()
            .and_then(|id| {
                ui.window(id)
                    .filter(|window| window.has_style(WindowStyle::ExclusiveMouse))
                    .map(|_| id)
            })
            .or_else(|| {
                ui.visible().find_map(|(id, window)| {
                    (window.accepts_input() && window.tree.hit_root(point)).then_some(id)
                })
            });
        let Some(owner) = merchant.map(|(id, _)| id).or_else(|| {
            under_pointer.filter(|&id| ui.window(id).is_some_and(|window| window.allows_hover()))
        }) else {
            return Self::hide(windows, ui);
        };
        let mut composer = Composer {
            strings: Strings {
                text,
                formats: &mut self.formats,
            },
            settings,
            rows,
            body_limit: self.limit.as_ref(),
            money_items: &self.money_items,
        };
        let lines = if let Some(id) = Status::title(windows, ui, rows, owner, point) {
            composer.plain(id)
        } else {
            let source = source::View {
                sources: &self.sources,
                carried: &self.carried,
                data,
                inventory,
            };
            let view = view_items
                .into_iter()
                .flatten()
                .find(|(window, _)| *window == owner)
                .map(|(_, item)| source::Hovered::new(Kind::View, data.item(item)));
            let merchant = merchant.map(|(_, entry)| {
                let mut hovered = Hovered::new(entry.kind, data.item(&entry.item));
                hovered.fields = entry.fields.clone();
                hovered.fields.expires_minutes = (entry.lifetime != 0).then_some(entry.lifetime / 60);
                hovered
            });
            let Some(mut hover) = merchant
                .or(view)
                .or_else(|| source.hover_on_page(windows, ui, owner, point, &self.money_items, shop_page))
            else {
                return Self::hide(windows, ui);
            };
            if hover.item.view.is_none() && !self.money_items.contains(&hover.item.number) {
                return Self::hide(windows, ui);
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs());
            if let Some(allowed) = hover.repair {
                if let Some(id) = windows.id(layout::INFO) {
                    ui.hide_immediately(id);
                }
                let ctx = ItemContext {
                    item: hover.item,
                    kind: hover.kind,
                    window: &hover.fields,
                    player,
                    now,
                };
                let blocked = !allowed
                    || ctx.has("flags", "no_repair")
                    || self
                        .repair_cannot
                        .as_ref()
                        .is_some_and(|condition| condition.evaluate(&ctx));
                let price = hover
                    .fields
                    .price_percent
                    .filter(|_| !blocked)
                    .and_then(|percent| repair_price(text.profile, hover.item, percent));
                hover.fields.repair_price = price;
                let (lines, colour) = composer.repair(&hover, player.money);
                layout::repair(windows, ui, settings, point, lines, colour);
                return;
            }
            let seal = hover
                .item
                .instance
                .filter(|item| crate::m13::seal::eligible(text.profile, SealMode::Unseal, item.item))
                .and_then(|item| seals.get(&item.serial));
            if let Some(record) = seal {
                hover.fields.sealed_name = Some(&record.name);
                hover.fields.sealed_level = Some(record.level);
                hover.fields.sealed_progress = Some(u32::from(record.progress));
                hover.fields.sealed_race = Some(record.race);
                hover.fields.sealed_class = Some(record.class);
            }
            let mut rule = ExtraRule::new(rules, &mut self.extra);
            let mut lines = composer.hovered(&hover, &source, player, (now, seal), |item, ctx, part| {
                rule.tooltip_extra(item, ctx, part)
            });
            if let Some(record) = familiar_record(hover.item, familiar_records) {
                let ctx = ItemContext {
                    item: hover.item,
                    kind: hover.kind,
                    window: &hover.fields,
                    player,
                    now,
                };
                composer.familiar_rows(&ctx, record, &mut lines);
            }
            lines
        };
        if let Some(id) = windows.id(layout::REPAIR) {
            ui.hide_immediately(id);
        }
        self.layout
            .paint(windows, ui, metrics, presentation, point, lines);
    }
}

struct Strings<'a, 'b> {
    text: Text<'a>,
    formats: &'b mut BTreeMap<String, Formatter>,
}

impl Strings<'_, '_> {
    fn fmt<'a>(
        &mut self,
        language: &str,
        template: &str,
        args: impl FnMut(&str) -> Option<Argument<'a>>,
    ) -> String {
        if !self.formats.contains_key(language) {
            self.formats.insert(language.into(), Formatter::new(language));
        }
        self.formats
            .get(language)
            .map_or_else(String::new, |formatter| formatter.format(template, args))
    }

    fn id<'a>(&mut self, id: &str, args: impl FnMut(&str) -> Option<Argument<'a>>) -> String {
        let resolved = self.text.catalog.resolve(self.text.language, id);
        self.fmt(resolved.language, &resolved.text, args)
    }

    fn optional<'a>(&mut self, id: ItemString, args: impl FnMut(&str) -> Option<Argument<'a>>) -> String {
        let Some(resolved) = id.resolve(self.text.profile, self.text.catalog, self.text.language) else {
            return String::new();
        };
        self.fmt(resolved.language, &resolved.text, args)
    }

    fn row<'a>(&mut self, template: &str, args: impl FnMut(&str) -> Option<Argument<'a>>) -> String {
        if template.contains('.') && is_valid_string_id(template) {
            return self.id(template, args);
        }
        let language = if self.text.language.is_empty() {
            cs_profile::engine::fonts::default_language(self.text.profile)
        } else {
            self.text.language
        };
        self.fmt(language, template, args)
    }
}

pub(super) struct ItemContext<'a> {
    pub item: Item<'a>,
    pub kind: Kind,
    pub window: &'a WindowFields<'a>,
    pub player: &'a PlayerValues<'a>,
    pub now: u64,
}

impl ItemContext<'_> {
    fn state(&self, column: &str) -> Option<Column<'_>> {
        let state = self.item.instance?.state;
        self.player
            .table("item_states")?
            .get(u32::from(state))?
            .get(column)
    }

    fn instance_value(&self, field: &str) -> Option<Value<'_>> {
        match field {
            "count" => Some(Value::Int(i128::from(self.item.count?))),
            "durability" if self.kind != Kind::View => {
                Some(Value::Int(i128::from(self.item.instance?.durability)))
            }
            "state" => Some(Value::Int(i128::from(self.item.instance?.state))),
            "expires_in" => Some(Value::Int(i128::from(
                self.window
                    .expires_minutes
                    .map(u64::from)
                    .or_else(|| Some(self.item.instance?.expires?.saturating_sub(self.now) / 60))
                    .or_else(|| {
                        if matches!(self.kind, Kind::Mall | Kind::ShopBuy) {
                            let minutes = self.item.view?.get("lifetime")?.as_u32()?;
                            (minutes != 0).then_some(u64::from(minutes))
                        } else {
                            None
                        }
                    })?,
            ))),
            _ => None,
        }
    }

    fn player_argument(&self, field: &str) -> Option<Argument<'_>> {
        self.player.argument(field).or_else(|| {
            let key = field.strip_prefix("stat.").unwrap_or(field);
            // Conditions only accept declared stat keys. In the rule view absent values remain absent.
            self.player
                .table("stats")?
                .rows()
                .any(|row| row.get("key") == Some(Column::Str(key)))
                .then(|| Argument::Int(self.player.stat(key)))
        })
    }

    fn suppressed_field(&self, field: &str) -> bool {
        (matches!(self.kind, Kind::View | Kind::StallBoard)
            && matches!(field, "durability" | "durability_max"))
            || (matches!(self.kind, Kind::View | Kind::Showcase)
                && matches!(
                    field,
                    "price"
                        | "buy_price"
                        | "sell_price"
                        | "repair_price"
                        | "mall_price"
                        | "stall_price"
                        | "currency"
                ))
    }
}

impl Context for ItemContext<'_> {
    fn value(&self, field: &str) -> Option<Value<'_>> {
        if self.suppressed_field(field) {
            return None;
        }
        match field {
            "ctx" => Some(Value::Name(self.kind.name())),
            "number" | "id" => Some(Value::Int(self.item.number.into())),
            "count" | "durability" | "state" | "expires_in" => self.instance_value(field),
            _ => {
                if let Some(field) = field.strip_prefix("player.") {
                    return argument_value(self.player_argument(field)?);
                }
                if let Some(key) = field.strip_prefix("prop.") {
                    let row = self
                        .player
                        .table("item_props")?
                        .rows()
                        .find(|row| row.get("key") == Some(Column::Str(key)))?;
                    let Some(Column::UInt(id)) = row.get("id") else {
                        return None;
                    };
                    let value = self
                        .item
                        .instance?
                        .props
                        .iter()
                        .find(|prop| u64::from(prop.id) == id)?
                        .value;
                    return Some(Value::Int(i128::from(value)));
                }
                if let Some(value) = self.window.raw(field) {
                    return argument_value(value);
                }
                let item = self.item.view?.get(field)?;
                if let ItemValue::List(values) = item {
                    return Some(Value::List(
                        values
                            .into_iter()
                            .map(Value::from_column)
                            .collect::<Option<_>>()?,
                    ));
                }
                if let ItemValue::Flags(flags) = item {
                    return Some(Value::List(flags.names().map(Value::Name).collect()));
                }
                match item {
                    ItemValue::Null => Some(Value::Null),
                    ItemValue::Bool(value) => Some(Value::Bool(value)),
                    _ => argument_value(column_argument(item)?),
                }
            }
        }
    }

    fn has(&self, field: &str, name: &str) -> bool {
        if field == "flags"
            && matches!(self.state("flags"), Some(Column::Flags(flags)) if flags.names().any(|flag| flag == name))
        {
            return true;
        }
        matches!(self.item.view.and_then(|item| item.get(field)), Some(ItemValue::Flags(flags)) if flags.contains(name))
    }
}

fn column_argument(value: ItemValue<'_>) -> Option<Argument<'_>> {
    Some(match value {
        ItemValue::UInt(value) => Argument::UInt(value),
        ItemValue::Int(value) => Argument::Int(value),
        ItemValue::F64(value) => Argument::Float(value),
        ItemValue::F32(value) => Argument::Float(f64::from(value)),
        ItemValue::Str(value)
        | ItemValue::Asset(value)
        | ItemValue::Text(value)
        | ItemValue::Enum { name: value, .. } => Argument::Text(value),
        ItemValue::Bool(value) => Argument::Text(if value { "true" } else { "false" }),
        ItemValue::Flags(flags) => Argument::UInt(flags.bits()),
        ItemValue::Null | ItemValue::List(_) => return None,
    })
}

fn scalar_argument(value: Value<'_>) -> Option<Argument<'_>> {
    Some(match value {
        Value::Int(value) if value < 0 => Argument::Int(i64::try_from(value).ok()?),
        Value::Int(value) => Argument::UInt(u64::try_from(value).ok()?),
        Value::Float(value) => Argument::Float(value),
        Value::Name(value) => Argument::Text(value),
        Value::Bool(value) => Argument::Text(if value { "true" } else { "false" }),
        Value::Null | Value::List(_) => return None,
    })
}

fn localized_column(
    strings: &mut Strings<'_, '_>,
    value: Option<ItemValue<'_>>,
    player_name: &str,
) -> Option<String> {
    let ItemValue::Text(id) = value? else { return None };
    Some(strings.id(id, |field| {
        (field == "selfname").then_some(Argument::Text(player_name))
    }))
}

fn shown_name(strings: &mut Strings<'_, '_>, view: Option<ItemView<'_>>, player_name: &str) -> String {
    let name =
        localized_column(strings, view.and_then(|view| view.get("name")), player_name).unwrap_or_default();
    let upgrade = view
        .and_then(|view| view.get("upgrade"))
        .and_then(|col| col.as_u32())
        .unwrap_or(0);
    if upgrade == 0 {
        return name;
    }
    let text = strings.text;
    let language = text.language.to_ascii_lowercase();
    let default = cs_profile::engine::fonts::default_language(text.profile).to_ascii_lowercase();
    let args = |field: &str| match field {
        "name" => Some(Argument::Text(&name)),
        "upgrade" => Some(Argument::UInt(upgrade.into())),
        _ => None,
    };
    match text
        .catalog
        .get(&language, "items.name_upgrade")
        .or_else(|| text.catalog.get(&default, "items.name_upgrade"))
    {
        Some(resolved) => strings.fmt(resolved.language, &resolved.text, args),
        None => strings.fmt(text.language, "{name} +{upgrade}", args),
    }
}

pub(crate) fn display_name(data: &crate::items::core::Data<'_>, item: u32, player_name: &str) -> String {
    let mut formats = BTreeMap::new();
    let mut strings = Strings {
        text: Text {
            profile: data.profile,
            catalog: data.catalog,
            language: data.language,
        },
        formats: &mut formats,
    };
    shown_name(&mut strings, data.item(item), player_name)
}

struct ItemText<'a> {
    name: &'a str,
    description: Option<&'a str>,
    state: Option<&'a str>,
    currency: Option<&'a str>,
}

impl ItemText<'_> {
    fn argument<'a>(&'a self, ctx: &'a ItemContext<'a>, field: &str) -> Option<Argument<'a>> {
        match field {
            "name" => Some(Argument::Text(self.name)),
            "description" => self.description.map(Argument::Text),
            "state" => self.state.map(Argument::Text),
            "currency" => self
                .currency
                .map(Argument::Text)
                .or_else(|| ctx.window.raw(field)),
            "selfname" => Some(Argument::Text(&ctx.player.character.summary.name)),
            "stall_price" | "mall_price" | "mall_count" | "mall_left" => Some(
                if ctx.suppressed_field(field) {
                    None
                } else {
                    ctx.window.raw(field)
                }
                .unwrap_or(Argument::Blank),
            ),
            "expires_in" if matches!(ctx.kind, Kind::Mall | Kind::ShopBuy) => Some(
                ctx.value(field)
                    .and_then(scalar_argument)
                    .unwrap_or(Argument::Blank),
            ),
            _ => {
                if ctx.suppressed_field(field) {
                    return None;
                }
                if let Some(value) = ctx.window.raw(field) {
                    return Some(value);
                }
                if let Some(field) = field.strip_prefix("player.") {
                    return ctx.player_argument(field);
                }
                if let Some(value) = ctx.item.view.and_then(|item| item.get(field))
                    && !matches!(field, "count" | "durability" | "expires_in")
                {
                    return column_argument(value);
                }
                scalar_argument(ctx.value(field)?)
            }
        }
    }
}

fn seal_condition(condition: &str, ctx: &ItemContext<'_>) -> bool {
    use cs_profile::items::condition::{Condition, FieldKind};
    // The profile's condition cache currently covers the ordinary item tooltip rows.
    Condition::parse(condition, |field| {
        if field == "flags" {
            return Some(FieldKind::Flags);
        }
        ctx.value(field).map(|value| match value {
            Value::Bool(_) => FieldKind::Bool,
            Value::List(_) => FieldKind::List,
            _ => FieldKind::Value,
        })
    })
    .is_ok_and(|condition| condition.evaluate(ctx))
}

fn seal_tooltip_rows(profile: &Profile) -> Vec<TooltipLine> {
    use crate::m13::{field, string};
    use cs_profile::ProfileValue as V;

    profile
        .list("ixc.seal.tooltip.rows")
        .unwrap_or_default()
        .iter()
        .map(|row| {
            let text = |key, default: &str| field(row, key).and_then(string).unwrap_or(default).to_owned();
            let flag = |key| field(row, key) == Some(&V::Bool(true));
            let colours = match field(row, "colours") {
                Some(V::List(rows)) => rows
                    .iter()
                    .filter_map(|row| {
                        let when = string(field(row, "when")?)?.into();
                        let V::Int(colour) = field(row, "colour")? else {
                            return None;
                        };
                        Some(ColourRule {
                            when,
                            colour: *colour as u32,
                        })
                    })
                    .collect(),
                _ => Vec::new(),
            };
            TooltipLine {
                when: text("when", ""),
                text: text("text", ""),
                style: text("style", "body"),
                colours,
                align: match field(row, "align").and_then(string) {
                    Some("left") => Align::Left,
                    _ => Align::Centre,
                },
                split: flag("split"),
                rule: flag("rule"),
                tail: flag("tail"),
                part: text("part", ""),
            }
        })
        .collect()
}

struct Composer<'a, 'b> {
    strings: Strings<'a, 'b>,
    settings: &'a Settings,
    rows: &'a Rows,
    body_limit: Option<&'a TooltipBodyLimit>,
    money_items: &'a [u32],
}

impl Composer<'_, '_> {
    fn hovered(
        &mut self,
        hover: &Hovered<'_>,
        source: &source::View<'_>,
        player: &PlayerValues<'_>,
        (now, seal): (u64, Option<&SealRecord>),
        mut extra: impl FnMut(Item<'_>, &RuleContext<'_>, &str) -> Vec<ExtraLine>,
    ) -> Vec<Line> {
        let ctx = ItemContext {
            item: hover.item,
            kind: hover.kind,
            window: &hover.fields,
            player,
            now,
        };
        self.item(&ctx, seal, |item, part| {
            let rule_ctx = RuleContext {
                kind: hover.kind,
                worn: hover.worn,
                pos: hover.pos,
                player: RulePlayer {
                    name: &player.character.summary.name,
                    values: player,
                    equipment: source.equipment(&player.character.summary.equipment),
                },
                window: &hover.fields,
            };
            extra(item, &rule_ctx, part)
        })
    }

    fn item(
        &mut self,
        ctx: &ItemContext<'_>,
        seal: Option<&SealRecord>,
        mut extra: impl FnMut(Item<'_>, &str) -> Vec<ExtraLine>,
    ) -> Vec<Line> {
        let max = usize::from(self.settings.tooltip_max_lines).min(LINE_COUNT);
        let name = shown_name(
            &mut self.strings,
            ctx.item.view,
            &ctx.player.character.summary.name,
        );
        if self.money_items.contains(&ctx.item.number) {
            let count = ctx.item.count.unwrap_or(0);
            let text = if count == 0 {
                name
            } else {
                self.strings
                    .row(&self.settings.tooltip_money_line, |field| match field {
                        "count" => Some(Argument::UInt(count)),
                        "name" => Some(Argument::Text(&name)),
                        _ => None,
                    })
            };
            return vec![Line {
                text,
                colour: WHITE,
                style: "title".into(),
                align: Align::Centre,
            }];
        }

        let player_name = &ctx.player.character.summary.name;
        let description = localized_column(
            &mut self.strings,
            ctx.item.view.and_then(|view| view.get("description")),
            player_name,
        );
        let state = text_label(ctx.state("label"), &mut self.strings);
        let currency = ctx
            .window
            .currency
            .filter(|&id| id != 0)
            .and_then(|id| ctx.player.table("currencies")?.get(u32::from(id))?.get("label"));
        let currency = text_label(currency, &mut self.strings);
        let item_text = ItemText {
            name: &name,
            description: description.as_deref(),
            state: state.as_deref(),
            currency: currency.as_deref(),
        };

        let limit = self.body_limit.map_or(max, |limit| {
            usize::from(if ctx.kind.priced() {
                limit.priced
            } else {
                limit.plain
            })
            .min(max)
        });
        let mut body = Vec::with_capacity(max);
        let mut tail = Vec::new();
        let profile = self.strings.text.profile;
        let seal_rows = seal.map_or_else(Vec::new, |_| seal_tooltip_rows(profile));
        let replace = seal.is_some() && profile.bool("ixc.seal.tooltip.replace").unwrap_or(false);
        let text = self.strings.text;
        let race = seal.map(|seal| {
            crate::m13::seal::table_label(text.catalog, text.language, ctx.player.table("races"), seal.race)
        });
        let class = seal.map(|seal| {
            crate::m13::seal::table_label(
                text.catalog,
                text.language,
                ctx.player.table("classes"),
                seal.class,
            )
        });
        let progress = seal.map(|seal| {
            let format = profile.str("ixc.seal.progress_format").unwrap_or("{:.0}");
            let precision = format
                .strip_prefix("{:.")
                .and_then(|value| value.strip_suffix('}'))
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            Formatter::new(text.language)
                .with_default_float_precision(precision)
                .format("{progress}", |_| {
                    Some(Argument::Float(f64::from(seal.progress) / 100.0))
                })
        });
        for (index, row) in self.rows.tooltip_lines.iter().chain(&seal_rows).enumerate() {
            if replace && index < self.rows.tooltip_lines.len() && self.has_level_or_progress(&row.text) {
                continue;
            }
            let target = if row.tail { &mut tail } else { &mut body };
            let bound_row = index >= self.rows.tooltip_lines.len();
            let applies = |condition: &str| {
                holds(profile, condition, ctx)
                    || bound_row
                        && profile.item_conditions().get(condition).is_none()
                        && seal_condition(condition, ctx)
            };
            if target.len() >= if row.tail { max } else { limit } || !applies(&row.when) {
                continue;
            }
            let room = max - target.len();
            if row.rule {
                target.extend(
                    extra(ctx.item, &row.part)
                        .into_iter()
                        .take(EXTRA_LIMIT)
                        .take(room)
                        .filter(|line| self.rows.tooltip_styles.contains_key(&line.style))
                        .filter_map(|line| {
                            let id = line.text.as_str();
                            if self.template_suppressed(id, ctx) {
                                return None;
                            }
                            let text = self
                                .strings
                                .id(id, |name| line.args.get(name).map(RuleArgument::value));
                            Some((
                                index,
                                Line {
                                    text,
                                    colour: line.colour,
                                    style: line.style,
                                    align: line.align,
                                },
                            ))
                        }),
                );
                continue;
            }
            if self.template_suppressed(&row.text, ctx) {
                continue;
            }
            let text = self.strings.row(&row.text, |field| {
                if let Some(record) = seal {
                    match field {
                        "sealed_name" => return Some(Argument::Text(&record.name)),
                        "sealed_level" => return Some(Argument::UInt(record.level.into())),
                        "sealed_progress" => return progress.as_deref().map(Argument::Text),
                        "sealed_race" => return race.as_deref().map(Argument::Text),
                        "sealed_class" => return class.as_deref().map(Argument::Text),
                        _ => {}
                    }
                }
                item_text.argument(ctx, field)
            });
            let colour = row
                .colours
                .iter()
                .find(|rule| rule.when != "default" && applies(&rule.when))
                .or_else(|| row.colours.iter().find(|rule| rule.when == "default"))
                .map_or(WHITE, |rule| rule.colour);
            let add = |text: &str| {
                target.push((
                    index,
                    Line {
                        text: text.into(),
                        colour,
                        style: row.style.clone(),
                        align: row.align,
                    },
                ))
            };
            // A line break in the formatted text (a localised column's lines) starts a new line; `split` also
            // breaks at `|`.
            let parts = text.split(|c| c == '\n' || (row.split && c == '|'));
            parts
                .map(|part| part.strip_suffix('\r').unwrap_or(part))
                .take(room)
                .for_each(add);
        }
        if self.body_limit.is_none() {
            body.truncate(max.saturating_sub(tail.len()));
        }
        body.append(&mut tail);
        body.sort_by_key(|&(index, _)| index);
        body.into_iter().take(max).map(|(_, line)| line).collect()
    }

    fn has_level_or_progress(&self, template: &str) -> bool {
        let text = self.strings.text;
        let resolved = text.catalog.resolve(text.language, template);
        let template = if is_valid_string_id(template) {
            &resolved.text
        } else {
            template
        };
        template
            .split('{')
            .skip(1)
            .any(|rest| matches!(rest.split([':', '}']).next(), Some("level" | "progress")))
    }

    fn template_suppressed(&self, template: &str, ctx: &ItemContext<'_>) -> bool {
        if !matches!(ctx.kind, Kind::View | Kind::Showcase | Kind::StallBoard) {
            return false;
        }
        let resolved = (template.contains('.') && is_valid_string_id(template)).then(|| {
            self.strings
                .text
                .catalog
                .resolve(self.strings.text.language, template)
        });
        let template = resolved
            .as_ref()
            .map_or(template, |resolved| resolved.text.as_ref());
        template.split('{').skip(1).any(|rest| {
            rest.split([':', '}'])
                .next()
                .is_some_and(|field| ctx.suppressed_field(field))
        })
    }

    fn familiar_rows(
        &mut self,
        ctx: &ItemContext<'_>,
        record: &crate::session::m13::FamiliarRecord,
        lines: &mut Vec<Line>,
    ) {
        let text = self.strings.text;
        let Some(rows) = text.profile.list("fam.tooltip.rows") else {
            return;
        };
        let percent = |key, n| crate::m13::familiars::percent(text.profile, text.language, key, n);
        let progress = percent("fam.tooltip.progress_format", record.progress);
        let satiety = percent("fam.tooltip.satiety_format", record.satiety);
        let arguments = |field: &str| match field {
            "name" => Some(Argument::Text(&record.name)),
            "level" => Some(Argument::UInt(u64::from(record.level))),
            "progress" => Some(Argument::Text(&progress)),
            "satiety" => Some(Argument::Text(&satiety)),
            _ => None,
        };
        let max = usize::from(self.settings.tooltip_max_lines).min(LINE_COUNT);
        for row in rows {
            let ProfileValue::Record(row) = row else { continue };
            let value = |field| match row.get(field) {
                Some(ProfileValue::Str(value)) => Some(value.as_str()),
                _ => None,
            };
            let Some(id) = value("text") else { continue };
            if value("when").is_some_and(|when| !holds(text.profile, when, ctx)) {
                continue;
            }
            let style = value("style").unwrap_or("body");
            let align = match value("align") {
                Some("centre") => Align::Centre,
                _ => Align::Left,
            };
            let colour = match row.get("colours") {
                Some(ProfileValue::List(colours)) => colours
                    .iter()
                    .find_map(|value| {
                        let ProfileValue::Record(value) = value else {
                            return None;
                        };
                        let (Some(ProfileValue::Str(when)), Some(ProfileValue::Int(colour))) =
                            (value.get("when"), value.get("colour"))
                        else {
                            return None;
                        };
                        (when == "default" || holds(text.profile, when, ctx))
                            .then(|| u32::try_from(*colour).ok())
                            .flatten()
                    })
                    .unwrap_or(WHITE),
                _ => WHITE,
            };
            let args: Vec<_> = ["name", "level", "progress", "satiety"]
                .into_iter()
                .filter_map(|key| Some((key, arguments(key)?)))
                .collect();
            let label = crate::m13::familiars::localized(text, id, &args).unwrap_or_default();
            let split = matches!(row.get("split"), Some(ProfileValue::Bool(true)));
            let chunks: Vec<_> = if split {
                label.split('|').collect()
            } else {
                vec![&label]
            };
            lines.extend(
                chunks
                    .into_iter()
                    .take(max.saturating_sub(lines.len()))
                    .map(|text| Line {
                        text: text.into(),
                        style: style.into(),
                        align,
                        colour,
                    }),
            );
        }
    }

    fn plain(&mut self, id: &str) -> Vec<Line> {
        let Some(text) = self
            .strings
            .text
            .optional_format(id, &[])
            .filter(|text| !text.is_empty())
        else {
            return Vec::new();
        };
        text.split('|')
            .take(usize::from(self.settings.tooltip_max_lines).min(LINE_COUNT))
            .enumerate()
            .map(|(index, text)| Line {
                text: text.into(),
                colour: WHITE,
                style: if index == 0 { "title" } else { "body" }.into(),
                align: if index == 0 { Align::Centre } else { Align::Left },
            })
            .collect()
    }

    fn repair(&mut self, hover: &Hovered<'_>, money: u64) -> ([Option<String>; 4], u32) {
        let Some(price) = hover.fields.repair_price else {
            return (
                [
                    Some(self.strings.optional(ItemString::RepairCannot, |_| None)),
                    None,
                    None,
                    None,
                ],
                self.settings.repair_price_colour,
            );
        };
        let current = hover.item.instance.map_or(0, |item| item.durability);
        let max = hover.item.max_durability();
        let lines = [
            (ItemString::RepairTitle, "", 0),
            (ItemString::RepairMax, "durability_max", u64::from(max)),
            (ItemString::RepairCurrent, "durability", u64::from(current)),
            (ItemString::RepairPrice, "repair_price", price),
        ]
        .map(|(id, field, number)| {
            Some(
                self.strings
                    .optional(id, |name| (name == field).then_some(Argument::UInt(number))),
            )
        });
        let colour = if price > money {
            self.settings.repair_short_colour
        } else {
            self.settings.repair_price_colour
        };
        (lines, colour)
    }
}

fn text_label(value: Option<Column<'_>>, strings: &mut Strings<'_, '_>) -> Option<String> {
    match value? {
        Column::Text(id) => Some(strings.id(id, |_| None)),
        _ => None,
    }
}

// TODO(engine #9, ISV-140): route these fallbacks through the shared price projection when
// the client can execute shared rules. The published ShopOpen quote is already authoritative.
fn sell_price(profile: &Profile, item: Item<'_>) -> u64 {
    let divisor = price_divisor(profile, "shop.sell_divisor", 4);
    if item.price() == 0 {
        0
    } else {
        (item.price() / divisor).max(1)
    }
}

fn repair_price(profile: &Profile, item: Item<'_>, price_percent: u16) -> Option<u64> {
    let max = item.max_durability();
    let missing = max.saturating_sub(item.instance?.durability);
    let denominator = u128::from(max) * 100 * u128::from(price_divisor(profile, "repair.divisor", 2));
    let numerator = u128::from(item.price()) * u128::from(missing) * u128::from(price_percent);
    Some(
        u64::try_from(numerator.checked_div(denominator)? + u128::from(numerator % denominator != 0))
            .unwrap_or(u64::MAX),
    )
}

fn price_divisor(profile: &Profile, key: &str, default: u64) -> u64 {
    profile
        .int(key)
        .and_then(|value| u64::try_from(value).ok())
        .filter(|&value| value != 0)
        .unwrap_or(default)
}

#[cfg(test)]
mod tests;
