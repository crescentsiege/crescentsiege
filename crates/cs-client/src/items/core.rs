//! Shared server copy, presentation, pointer gestures and request lifetimes.

use std::collections::{BTreeMap, HashMap, HashSet};

use cs_formats::{
    layout::{NodeKind, Rect},
    strings::{
        Catalog, Resolved,
        format::{Formatter, Value as Format},
    },
    table::{Table, Value as Column},
};
use cs_profile::{
    Profile,
    engine::{
        items::{self, ItemProfile},
        items_ui::{CellRole, CountDisplay, Options, Rows, builtin_english, money_template, weight_template},
    },
    items::condition::{Context, Value},
};
use cs_ui::{
    NodeId, UiEvent,
    controls::ControlState,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::{CursorPosition, UiInput},
    windows::{WindowId, WindowManager},
};
use cs_world::items::{ItemValue, ItemView, resolve_rows};

use super::{Windows, tooltip::DrawnCell};
use crate::session::messages::{
    ClientMessage, EntityId, InventoryReason, ItemCode, ItemDetail, ItemInst, LootEntry, NpcWindow, Pos,
    ServerMessage, TradeEntry, TradePhase, TradeSide,
};

pub type Place = (u8, u16);
pub type Places = BTreeMap<Place, ItemInst>;
pub type Changes = BTreeMap<Place, Option<ItemInst>>;

pub fn place(pos: Pos) -> Place {
    (pos.area, pos.index)
}
pub fn pos((area, index): Place) -> Pos {
    Pos { area, index }
}

#[derive(Debug, Default)]
pub struct Copy {
    pub revision: u64,
    pub slots: Places,
    pub areas: BTreeMap<u8, u16>,
    pub money: u64,
    pub weight: u32,
    pub capacity: u32,
    pub money_known: bool,
    pub weight_known: bool,
    pub storage: Option<Storage>,
    pub trade_phase: Option<TradePhase>,
    pub trade_own: Offers,
    pub trade_partner: Offers,
    pub loot: Option<Loot>,
}

#[derive(Debug)]
pub struct Storage {
    pub npc: EntityId,
    pub area: u8,
    pub size: u16,
    pub pages: u8,
    pub money: u64,
}

#[derive(Debug, Default)]
pub struct Offers {
    pub items: Vec<TradeEntry>,
    pub money: u64,
}

#[derive(Debug)]
pub struct Loot {
    pub bundle: EntityId,
    pub money: u64,
    pub entries: Vec<LootEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Source {
    Place(Place),
    TradeBag(Place),
    TradeOwn(u8),
    TradePartner(u8),
    Loot(u8),
    LootMoney(u32),
    EmptyLoot,
    Shop(u8, u8),
    Merchant(WindowId, u16),
    /// IWN-063A (Q-2413): a shop basket cell, by its index in `iwn.shop.basket.cells`.
    Basket(u8),
}

#[derive(Debug, Clone)]
pub struct Cell {
    pub window: WindowId,
    pub node: NodeId,
    pub count: Option<NodeId>,
    pub role: CellRole,
    pub source: Source,
}

#[derive(Debug, Clone)]
pub struct Hand {
    pub cell: Cell,
    pub item: ItemInst,
    pub size: [i32; 2],
}

pub(crate) fn rect_size([left, top, right, bottom]: [i32; 4]) -> [i32; 2] {
    [right.saturating_sub(left), bottom.saturating_sub(top)]
}

#[derive(Debug)]
struct Request {
    windows: Vec<WindowId>,
    expires: f64,
    preview: Changes,
    sound: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub colour: u32,
}

#[derive(Debug)]
pub struct CountDialog {
    pub owner: WindowId,
    pub window: WindowId,
    pub entry: NodeId,
    pub available: u64,
    pub icon: Option<ItemInst>,
}

#[derive(Debug, Default)]
pub struct Core {
    pub copy: Copy,
    merchant_icons: HashMap<WindowId, BTreeMap<u16, ItemInst>>,
    shop_icons: BTreeMap<(u8, u8), ItemInst>,
    /// IWN-063A (Q-2413): the goods each shop basket cell shows, by cell index.
    basket_icons: BTreeMap<u8, ItemInst>,
    /// IWN-063A (Q-2413): the serials of the bag items in the shop's sell basket; they stay in place, drawn as locked,
    /// and cannot be picked, moved or used.
    reserved: HashSet<u64>,
    pub hand: Option<Hand>,
    pub count: Option<CountDialog>,
    pub cursor: Option<CursorPosition>,
    right_press: Option<(NodeId, Source, u64)>,
    requests: BTreeMap<u16, Request>,
    reply_names: BTreeMap<u16, &'static str>,
    next_seq: u16,
    pub(crate) notices: Vec<Notice>,
    /// The string IDs of `notices` made from one string, by index into `notices` (HUD-109's groups, Q-2401).
    pub(crate) notice_strings: BTreeMap<usize, String>,
    pub(crate) sounds: Vec<String>,
    /// IWN-006 (Q-2247): the cells each window itself changed since it opened (a placement, a return or a
    /// service's result), by the source they show; they skip the `opening` count rows until the window next opens.
    changed_cells: HashMap<WindowId, HashSet<Source>>,
}

impl Copy {
    fn get(&self, source: Source) -> Option<ItemInst> {
        let (items, index) = match source {
            Source::Place(at) => return self.slots.get(&at).cloned(),
            Source::TradeBag(at) => {
                let mut item = self.slots.get(&at)?.clone();
                if let Some(offer) = self
                    .trade_own
                    .items
                    .iter()
                    .find(|offer| offer.inst.serial == item.serial)
                {
                    item.count = item.count.saturating_sub(offer.inst.count);
                }
                return (item.count > 0).then_some(item);
            }
            Source::Shop(..) | Source::Merchant(..) | Source::Basket(_) | Source::EmptyLoot => return None,
            Source::LootMoney(item) => {
                return Some(ItemInst {
                    serial: 0,
                    item,
                    count: 1,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                });
            }
            Source::TradeOwn(index) => (&self.trade_own.items, index),
            Source::TradePartner(index) => (&self.trade_partner.items, index),
            Source::Loot(index) => {
                let entry = self
                    .loot
                    .as_ref()?
                    .entries
                    .iter()
                    .find(|item| item.index == index)?;
                return Some(ItemInst {
                    serial: 0,
                    item: entry.item,
                    count: entry.count,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                });
            }
        };
        items
            .iter()
            .find(|item| item.index == index)
            .map(|item| item.inst.clone())
    }
}

impl Core {
    pub fn item(&self, source: Source) -> Option<ItemInst> {
        if let Source::Place(at) = source
            && let Some(item) = self
                .requests
                .values()
                .find_map(|request| request.preview.get(&at))
        {
            return item.clone();
        }
        if let Source::Shop(page, place) = source {
            return self.shop_icons.get(&(page, place)).cloned();
        }
        if let Source::Basket(index) = source {
            return self.basket_icons.get(&index).cloned();
        }
        if let Source::Merchant(window, index) = source {
            return self.merchant_icons.get(&window)?.get(&index).cloned();
        }
        self.copy.get(source)
    }

    pub(crate) fn set_merchant_icons(&mut self, window: WindowId, icons: BTreeMap<u16, ItemInst>) {
        let old = self.merchant_icons.remove(&window).unwrap_or_default();
        if old != icons {
            self.changed(|source| {
                matches!(source, Source::Merchant(id, index)
                    if id == window && old.get(&index) != icons.get(&index))
            });
        }
        if !icons.is_empty() {
            self.merchant_icons.insert(window, icons);
        }
    }

    pub(crate) fn finish_merchant_request(&mut self, ui: &mut WindowManager, seq: u16) {
        self.release(ui, seq);
    }

    pub fn set_shop_icons(&mut self, icons: BTreeMap<(u8, u8), ItemInst>) {
        let old = std::mem::take(&mut self.shop_icons);
        self.changed(|source| {
            matches!(source, Source::Shop(page, place)
            if old.get(&(page, place)) != icons.get(&(page, place)))
        });
        self.shop_icons = icons;
    }

    /// IWN-063A (Q-2413): the shop basket's goods by cell, and the serials of the bag items it holds for sale.
    pub(crate) fn set_basket(&mut self, icons: BTreeMap<u8, ItemInst>, reserved: HashSet<u64>) {
        let old = std::mem::take(&mut self.basket_icons);
        if old != icons {
            self.changed(
                |source| matches!(source, Source::Basket(index) if old.get(&index) != icons.get(&index)),
            );
        }
        self.basket_icons = icons;
        self.reserved = reserved;
    }

    /// IWN-063A (Q-2413): whether the bag item `source` shows is held in the shop's sell basket.
    pub fn reserved(&self, source: Source) -> bool {
        match source {
            Source::Place(at) | Source::TradeBag(at) => self.reserved_place(at),
            _ => false,
        }
    }

    /// IWN-063A (Q-2413): whether the item at `at` is held in the shop's sell basket.
    pub fn reserved_place(&self, at: Place) -> bool {
        !self.reserved.is_empty()
            && self
                .copy
                .slots
                .get(&at)
                .is_some_and(|item| self.reserved.contains(&item.serial))
    }

    pub(crate) fn has_pending_requests(&self) -> bool {
        !self.requests.is_empty()
    }

    pub fn pending(&self, seq: u16) -> bool {
        self.requests.contains_key(&seq)
    }

    pub fn clear_storage(&mut self) {
        if let Some(storage) = self.copy.storage.take() {
            self.changed(|source| matches!(source, Source::Place((area, _)) if area == storage.area));
            self.copy.slots.retain(|(area, _), _| *area != storage.area);
        }
    }

    pub fn clear_loot(&mut self) {
        if self.copy.loot.take().is_some() {
            self.changed(|source| matches!(source, Source::Loot(_)));
        }
    }

    pub fn locked(&self, window: WindowId) -> bool {
        self.requests
            .values()
            .any(|request| request.windows.contains(&window))
    }

    /// Register after the host accepts the send. Preview only the places changed by the plan.
    pub fn lock(
        &mut self,
        ui: &mut WindowManager,
        seq: u16,
        windows: Vec<WindowId>,
        expires: f64,
        preview: Changes,
        sound: Option<String>,
    ) {
        for &window in &windows {
            ui.set_locked(window, true);
            for &at in preview.keys() {
                self.change_place(window, at);
            }
        }
        self.requests.insert(
            seq,
            Request {
                windows,
                expires,
                preview,
                sound,
            },
        );
    }

    pub fn sequence(&mut self) -> u16 {
        while self.requests.contains_key(&self.next_seq) {
            self.next_seq = self.next_seq.wrapping_add(1);
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        // A timed-out request may never be answered. Discard its name when reusing the sequence.
        self.reply_names.remove(&seq);
        seq
    }

    pub(crate) fn track_reply(&mut self, seq: u16, name: &'static str) {
        self.reply_names.insert(seq, name);
    }

    pub(crate) fn take_reply(&mut self, seq: u16) -> Option<&'static str> {
        self.reply_names.remove(&seq)
    }

    /// IWN-006 (Q-2247): `window` opened, so its cells show as its opening fills them.
    pub(crate) fn opened(&mut self, window: WindowId) {
        self.changed_cells.remove(&window);
    }

    /// IWN-006 (Q-2247): `window` itself changed the item or count of its cell showing `source`.
    pub(crate) fn change_cell(&mut self, window: WindowId, source: Source) {
        self.changed_cells.entry(window).or_default().insert(source);
    }

    /// IWN-006 (Q-2247): a bag place shows in a window's bag cells and, in a trade window, its trade bag cells.
    fn change_place(&mut self, window: WindowId, at: Place) {
        self.change_cell(window, Source::Place(at));
        self.change_cell(window, Source::TradeBag(at));
    }

    /// IWN-006 (Q-2247): whether `window`'s cell showing `source` is still as the window's opening filled it.
    pub fn as_opened(&self, window: WindowId, source: Source) -> bool {
        self.changed_cells
            .get(&window)
            .is_none_or(|changed| !changed.contains(&source))
    }

    /// IWN-006 (Q-2247): a change that arrives while a window's request is pending is that window's own (its
    /// placement, return or service result; ISV-024 delivers the changes before the reply).
    fn requests_changed(&mut self, sources: &[Source], places: &[Place]) {
        let windows: Vec<_> = self
            .requests
            .values()
            .flat_map(|request| request.windows.iter().copied())
            .collect();
        for window in windows {
            for &source in sources {
                self.change_cell(window, source);
            }
            for &at in places {
                self.change_place(window, at);
            }
        }
    }

    fn release(&mut self, ui: &mut WindowManager, seq: u16) -> Option<Request> {
        let request = self.requests.remove(&seq)?;
        for &window in &request.windows {
            if !self.locked(window) {
                ui.set_locked(window, false);
            }
        }
        Some(request)
    }

    pub fn cancel_window(&mut self, ui: &mut WindowManager, window: WindowId) {
        let requests: Vec<_> = self
            .requests
            .iter()
            .filter_map(|(&seq, request)| request.windows.contains(&window).then_some(seq))
            .collect();
        for seq in requests {
            self.release(ui, seq);
        }
    }

    pub fn expire(&mut self, ui: &mut WindowManager, now: f64) -> Option<ClientMessage> {
        let expired: Vec<_> = self
            .requests
            .iter()
            .filter_map(|(&seq, request)| (now >= request.expires).then_some(seq))
            .collect();
        for &seq in &expired {
            self.release(ui, seq);
        }
        (!expired.is_empty()).then_some(ClientMessage::InventoryRequest)
    }

    fn changed(&mut self, affected: impl Fn(Source) -> bool) {
        if self.hand.as_ref().is_some_and(|hand| affected(hand.cell.source)) {
            self.hand = None;
        }
        if self.right_press.is_some_and(|(_, source, _)| affected(source)) {
            self.right_press = None;
        }
        for request in self.requests.values_mut() {
            request.preview.retain(|&at, _| !affected(Source::Place(at)));
        }
        self.copy.revision = self.copy.revision.wrapping_add(1);
    }

    pub fn observe(
        &mut self,
        ui: &mut WindowManager,
        data: &Data<'_>,
        message: &ServerMessage,
        request_name: Option<&str>,
    ) {
        match message {
            ServerMessage::Inventory {
                money,
                weight,
                capacity,
                areas,
                slots,
            } => {
                let storage = self.copy.storage.as_ref().map(|storage| storage.area);
                self.changed(|source| {
                    matches!(source, Source::Place((area, _)) | Source::TradeBag((area, _)) if Some(area) != storage)
                });
                self.copy.slots.retain(|(area, _), _| Some(*area) == storage);
                self.copy
                    .slots
                    .extend(slots.iter().map(|slot| (place(slot.pos), slot.inst.clone())));
                self.copy.areas = areas.iter().map(|area| (area.area, area.size)).collect();
                self.copy.money = *money;
                self.copy.money_known = true;
                self.copy.weight_known = true;
                self.copy.weight = *weight;
                self.copy.capacity = *capacity;
            }
            ServerMessage::InventoryUpdate {
                reason,
                changes,
                money,
                weight,
                areas,
                notice,
            } => {
                let changes: Changes = changes
                    .iter()
                    .map(|change| (place(change.pos), change.inst.clone()))
                    .collect();
                let sizes: BTreeMap<_, _> = areas
                    .iter()
                    .flatten()
                    .map(|area| (area.area, area.size))
                    .collect();
                self.copy.areas.extend(&sizes);
                let storage = self.copy.storage.as_ref().map(|storage| storage.area);
                let closed = |(area, index)| {
                    Some(area) != storage
                        && sizes
                            .get(&area)
                            .is_some_and(|&size| size == 0 || (index >= size && !data.is_worn(area)))
                };
                self.changed(
                    |source| matches!(source, Source::Place(at) | Source::TradeBag(at) if changes.contains_key(&at) || closed(at)),
                );
                self.requests_changed(&[], &changes.keys().copied().collect::<Vec<_>>());
                if !sizes.is_empty() {
                    self.copy.slots.retain(|&at, _| !closed(at));
                }
                apply(&mut self.copy.slots, changes);
                if let Some(money) = money {
                    if self.copy.money_known {
                        self.money_line(data, *reason, self.copy.money, *money);
                    }
                    self.copy.money = *money;
                    self.copy.money_known = true;
                }
                if let Some(weight) = weight {
                    self.copy.weight_known = true;
                    self.copy.weight = weight.weight;
                    self.copy.capacity = weight.capacity;
                }
                if let Some(detail) = notice {
                    let id = detail.text.as_str();
                    if matches!(id, "items.worn_out" | "items.broken" | "items.expired") {
                        let arg = detail.args.first().map_or("", String::as_str);
                        let item = arg.parse::<u32>().map_or_else(
                            |_| arg.to_owned(),
                            |item| super::npc::controls::item_name(data, item),
                        );
                        if let Some(text) = data.text(id, &[("item", Format::Text(&item))]) {
                            self.notices.push(Notice {
                                text,
                                colour: data.fail_colour(),
                            });
                        }
                    } else {
                        self.detail(data, detail, data.fail_colour());
                    }
                }
            }
            ServerMessage::StorageOpen {
                npc,
                area,
                size,
                pages,
                money,
                slots,
            } => {
                let old = self.copy.storage.as_ref().map(|storage| storage.area);
                let replaced = |candidate| Some(candidate) == old || candidate == *area;
                self.changed(|source| matches!(source, Source::Place((area, _)) if replaced(area)));
                self.copy.slots.retain(|(area, _), _| !replaced(*area));
                self.copy
                    .slots
                    .extend(slots.iter().map(|slot| (place(slot.pos), slot.inst.clone())));
                self.copy.storage = Some(Storage {
                    npc: *npc,
                    area: *area,
                    size: *size,
                    pages: *pages,
                    money: *money,
                });
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::Storage,
                ..
            } if self
                .copy
                .storage
                .as_ref()
                .is_some_and(|storage| storage.npc == *npc) =>
            {
                self.clear_storage();
            }
            ServerMessage::LootContents {
                bundle,
                money,
                entries,
            } => {
                self.changed(|source| matches!(source, Source::Loot(_)));
                let old = self.copy.loot.as_ref().map_or(&[][..], |loot| &loot.entries[..]);
                let taken: Vec<_> = old
                    .iter()
                    .chain(entries)
                    .filter(|entry| !(old.contains(entry) && entries.contains(entry)))
                    .map(|entry| Source::Loot(entry.index))
                    .collect();
                self.requests_changed(&taken, &[]);
                self.copy.loot = Some(Loot {
                    bundle: *bundle,
                    money: *money,
                    entries: entries.clone(),
                });
            }
            ServerMessage::LootClosed { bundle, .. }
                if self.copy.loot.as_ref().is_some_and(|loot| loot.bundle == *bundle) =>
            {
                self.clear_loot();
            }
            ServerMessage::TradeOffers { side, items, money } => {
                let side_source = match side {
                    TradeSide::Own => Source::TradeOwn,
                    TradeSide::Partner => Source::TradePartner,
                };
                self.changed(|source| match source {
                    Source::TradeOwn(index) | Source::TradePartner(index) => source == side_source(index),
                    Source::TradeBag(_) => *side == TradeSide::Own,
                    _ => false,
                });
                if *side == TradeSide::Own {
                    // IWN-006 (Q-2247): an own offer's entries and the bag places they come from.
                    let old = &self.copy.trade_own.items;
                    let offered: Vec<_> = old
                        .iter()
                        .chain(items)
                        .filter(|entry| !(old.contains(entry) && items.contains(entry)))
                        .collect();
                    let sources: Vec<_> = offered
                        .iter()
                        .map(|entry| Source::TradeOwn(entry.index))
                        .collect();
                    let places: Vec<_> = self
                        .copy
                        .slots
                        .iter()
                        .filter(|(_, item)| offered.iter().any(|entry| entry.inst.serial == item.serial))
                        .map(|(&at, _)| at)
                        .collect();
                    self.requests_changed(&sources, &places);
                }
                let offers = match side {
                    TradeSide::Own => &mut self.copy.trade_own,
                    TradeSide::Partner => &mut self.copy.trade_partner,
                };
                *offers = Offers {
                    items: items.clone(),
                    money: *money,
                };
            }
            ServerMessage::TradeState { state, .. } => {
                if *state == TradePhase::None {
                    self.changed(|source| {
                        matches!(
                            source,
                            Source::TradeBag(_) | Source::TradeOwn(_) | Source::TradePartner(_)
                        )
                    });
                    self.copy.trade_own = Offers::default();
                    self.copy.trade_partner = Offers::default();
                }
                self.copy.trade_phase = Some(*state);
            }
            ServerMessage::ServiceResult { seq, code, .. } => {
                if let Some(request) = self.release(ui, *seq)
                    && *code == ItemCode::Ok
                {
                    self.sounds.extend(request.sound);
                }
            }
            ServerMessage::ItemResult { seq, code, detail } => {
                let request = self.release(ui, *seq);
                if *code == ItemCode::Ok {
                    if let Some(request) = request {
                        // ISV-024 delivers authoritative changes before a successful reply.
                        self.sounds.extend(request.sound);
                    }
                } else {
                    self.item_failure(data, request_name, *code, detail.as_ref());
                }
            }
            _ => {}
        }
    }

    pub(crate) fn item_failure(
        &mut self,
        data: &Data<'_>,
        request_name: Option<&str>,
        code: ItemCode,
        detail: Option<&ItemDetail>,
    ) {
        if let Some(text) = data.failure_text(request_name, code, detail) {
            self.notices.push(Notice {
                text,
                colour: data.fail_colour(),
            });
        }
    }

    pub fn fail(&mut self, data: &Data<'_>, code: ItemCode) {
        self.item_failure(data, None, code, None);
    }

    pub fn line(&mut self, data: &Data<'_>, id: &str, colour: u32) {
        if let Some(text) = data.text(id, &[]) {
            self.notice_from(id, text, colour);
        }
    }

    /// A notice made from string `id`, which puts its line in its HUD-109 group (Q-2401).
    pub(crate) fn notice_from(&mut self, id: &str, text: String, colour: u32) {
        self.notice_strings.insert(self.notices.len(), id.to_owned());
        self.notices.push(Notice { text, colour });
    }

    /// The notices so far, each with the ID of the string it was made from when it was made from one.
    pub(crate) fn take_notices(&mut self) -> Vec<(Notice, Option<String>)> {
        let mut strings = std::mem::take(&mut self.notice_strings);
        std::mem::take(&mut self.notices)
            .into_iter()
            .enumerate()
            .map(|(index, notice)| (notice, strings.remove(&index)))
            .collect()
    }

    /// IWN-097 (Q-1932): a change of the carried money from `old` to `new` by an `InventoryUpdate` whose `reason`
    /// `iwn.money_lines.reasons` lists prints `items.money.gained` or `items.money.lost` with the absolute change as
    /// `{amount}`, in `iwn.money_lines.gain_colour` or `.loss_colour`; no change prints nothing.
    fn money_line(&mut self, data: &Data<'_>, reason: InventoryReason, old: u64, new: u64) {
        let listed = reason.name().is_some_and(|name| {
            data.options
                .money_line_reasons
                .iter()
                .any(|listed| listed == name)
        });
        if !listed || old == new {
            return;
        }
        let (id, colour_key) = if new > old {
            ("items.money.gained", "iwn.money_lines.gain_colour")
        } else {
            ("items.money.lost", "iwn.money_lines.loss_colour")
        };
        let amount = new.abs_diff(old);
        if let Some(text) = data.text(id, &[("amount", Format::UInt(amount))]) {
            self.notice_from(id, text, data.integer(colour_key, u32::MAX));
        }
    }

    pub fn detail(&mut self, data: &Data<'_>, detail: &ItemDetail, colour: u32) {
        let text = data.detail_text(detail);
        self.notices.push(Notice { text, colour });
    }

    pub fn return_hand(&mut self) {
        self.hand = None;
        self.right_press = None;
    }

    pub fn track_visibility(&mut self, ui: &mut WindowManager) {
        let shown = |id| ui.window(id).is_some_and(|window| window.accepts_input());
        // IWN-006 (Q-2247): a closed window's changes end, so it shows its opening again when it next opens; a
        // window hidden with the whole interface stays open.
        self.changed_cells.retain(|&id, _| {
            ui.window(id)
                .is_some_and(|window| window.accepts_input() || window.hidden_by_hide_all())
        });
        if self.hand.as_ref().is_some_and(|hand| !shown(hand.cell.window)) {
            self.return_hand();
        }
        if self.count.as_ref().is_some_and(|count| {
            !shown(count.owner)
                || !shown(count.window)
                || ui
                    .window(count.window)
                    .is_none_or(|window| window.tree.node(count.entry).is_none())
        }) {
            self.close_count(ui, true);
        }
    }

    /// Pick and release are decided by each window. The gesture keeps identity and snapshots the item.
    pub fn gesture(
        &mut self,
        ui: &WindowManager,
        data: &Data<'_>,
        hand_cell: impl FnOnce(&str, CellRole) -> Option<NodeId>,
        input: &UiInput,
        cell: Option<Cell>,
        pick: bool,
    ) -> Gesture {
        self.cursor = input.cursor;
        // IWN-063A (Q-2413): a bag item in the shop's sell basket is not picked or right-clicked.
        let active = cell.filter(|cell| !self.locked(cell.window) && !self.reserved(cell.source));
        if input.right.press {
            self.right_press = active
                .as_ref()
                .and_then(|cell| Some((cell.node, cell.source, self.item(cell.source)?.serial)));
        }
        if input.right.release {
            let previous = self.right_press.take();
            if self.hand.is_none()
                && let Some(cell) = &active
                && let Some(item) = self.item(cell.source)
                && previous == Some((cell.node, cell.source, item.serial))
                && !input.right.double
            {
                return Gesture::Right(cell.clone(), item);
            }
        }
        if input.left.release {
            if let Some(hand) = self.hand.take()
                && (!input.left.double || active.as_ref().is_none_or(|cell| cell.node != hand.cell.node))
            {
                return Gesture::Drop(hand);
            }
        } else if input.left.press
            && pick
            && self.hand.is_none()
            && let Some(cell) = active
            && let Some(item) = self.item(cell.source)
            && let Some(window) = ui.window(cell.window)
            && let Some(node) = window.tree.node(cell.node)
        {
            self.sounds.extend(data.item_sound(ui, cell.window, &item));
            let rect = data
                .options
                .hand_cell
                .get(window.name())
                .and_then(|&role| hand_cell(window.name(), role))
                .and_then(|node| window.tree.node(node))
                .map(|node| node.rect)
                .unwrap_or(node.rect);
            self.hand = Some(Hand {
                cell,
                item,
                size: rect_size(rect).map(|side| side & !1),
            });
            return Gesture::Picked;
        }
        Gesture::None
    }

    pub fn icon_held(&self, node: NodeId) -> bool {
        self.hand.as_ref().is_some_and(|hand| hand.cell.node == node)
    }

    /// IWN-001, IWN-050 (Q-1909): the units each bag and storage cell of `cells` draws (a trade bag cell less its
    /// offer), none for a cell that shows no item, so no tooltip shows over it and a tooltip's `{count}` is the
    /// cell's. The source cell of a held icon shows no item, whatever its source.
    pub(crate) fn drawn_counts(&self, cells: &[Cell]) -> Vec<DrawnCell> {
        cells
            .iter()
            .filter(|cell| {
                matches!(cell.source, Source::Place(_) | Source::TradeBag(_)) || self.icon_held(cell.node)
            })
            .map(|cell| {
                let item = (!self.icon_held(cell.node))
                    .then(|| self.item(cell.source))
                    .flatten();
                (cell.node, item.map(|item| item.count))
            })
            .collect()
    }

    pub fn draw_hand(&self, data: &Data<'_>, ui: &WindowManager, list: &mut UiDrawList) {
        if let (Some(hand), Some(cursor)) = (&self.hand, self.cursor)
            && !self
                .count
                .as_ref()
                .is_some_and(|count| count.owner == hand.cell.window && count.icon.is_some())
            && let Some(window) = ui.window(hand.cell.window).filter(|window| window.visible())
        {
            let [w, h] = hand.size.map(|size| size as f32);
            let x = cursor.x as f32 - w / 2.0;
            let y = cursor.y as f32 - h / 2.0;
            data.draw_cell_icon(
                list,
                &hand.item,
                window.name(),
                Some(hand.cell.role),
                [x, y, x + w, y + h],
                false,
            );
        }
    }

    pub fn refresh_cell(&self, ui: &mut WindowManager, data: &Data<'_>, cell: &Cell) {
        let value = ui.window(cell.window).and_then(|window| {
            if self.icon_held(cell.node) || !window.tree.is_visible(cell.node) {
                return None;
            }
            if matches!(cell.source, Source::LootMoney(_)) {
                return self.copy.loot.as_ref().map(|loot| data.money(loot.money));
            }
            // IWN-063A (Q-2583): a shop basket cell counts by the rule of the shop's bag cells (`inv`). The window's
            // opening never fills the basket, so `opening` rows never match it.
            let (role, opened) = match cell.source {
                Source::Basket(_) => (CellRole::Inv, false),
                _ => (cell.role, self.as_opened(cell.window, cell.source)),
            };
            data.count(&self.item(cell.source)?, window.name(), role, opened)
                .map(|count| count.to_string())
        });
        if let Some(count) = cell.count
            && let Some(window) = ui.window_mut(cell.window)
            && let Some(node) = window.tree.node_mut(count)
        {
            node.text = Some(value.unwrap_or_default());
            crate::hud::set_text_effect(node, cs_profile::engine::hud::TextEffect::Drop);
        }
    }

    pub fn draw_cell(&self, ui: &WindowManager, data: &Data<'_>, cell: &Cell, list: &mut UiDrawList) {
        if !self.icon_held(cell.node)
            && let Some(window) = ui.window(cell.window)
            && window.tree.is_visible(cell.node)
            && let Some(node) = window.tree.node(cell.node)
            && let Some(item) = self.item(cell.source)
        {
            // IWN-063A (Q-2413): a bag item held in the shop's sell basket is drawn as locked.
            data.draw_cell_icon(
                list,
                &item,
                window.name(),
                Some(cell.role),
                node.rect.map(|n| n as f32),
                self.reserved(cell.source),
            );
        }
    }

    pub fn open_count(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        spec: CountPrompt,
    ) -> bool {
        let Some(window) = windows.id("count_dialog") else {
            return false;
        };
        let Some(entry) = windows.control(ui, "count_dialog", "edit_trade") else {
            return false;
        };
        let above = spec.above.unwrap_or_else(|| count_dialog_above(data.profile));
        // UIS-023 (Q-2473): a child dialog of the window it counts for, which stays open under it.
        if !ui.show_child(window, spec.owner, false) {
            return false;
        }
        if !place_count_dialog(ui, spec.owner, window, above) {
            ui.hide(window);
            return false;
        }
        ui.set_exclusive_mouse(window, true);
        let message = if spec.money {
            "items.count.amount"
        } else {
            "items.count.quantity"
        };
        windows.set_text(
            ui,
            "count_dialog",
            "String_PersonTradeEdit_Msg",
            data.text(message, &[]).unwrap_or_default(),
        );
        if let Some(dialog) = ui.window_mut(window)
            && let Some(node) = dialog.tree.node_mut(entry)
            && let NodeKind::Entry(style) = &mut node.kind
        {
            style.digits = true;
            style.max_bytes = 20;
            style.multi_line = false;
            // Select the starting value so typing replaces it and Enter can accept it.
            style.replace_on_first_key = false;
            let value = spec.start.map(|amount| amount.to_string()).unwrap_or_default();
            let mut entry_state = cs_ui::controls::entry::Entry::default();
            entry_state.select_all(&value);
            node.control = ControlState::Entry(entry_state);
            node.text = Some(value);
            dialog.tree.focus_entry(Some(entry));
        }
        self.count = Some(CountDialog {
            owner: spec.owner,
            window,
            entry,
            available: spec.available,
            icon: spec.icon,
        });
        true
    }

    pub fn count_answer(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        events: &[UiEvent],
    ) -> Option<u64> {
        let value = u64::try_from(self.count_submission(ui, windows, events)?).ok()?;
        if value > self.count.as_ref()?.available {
            return None;
        }
        self.close_count(ui, false);
        Some(value)
    }

    pub(super) fn count_submission(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        events: &[UiEvent],
    ) -> Option<u128> {
        let count = self.count.as_ref()?;
        let button = |role| windows.control(ui, "count_dialog", role);
        let ok = button("btn_ok");
        let cancel = button("btn_cancel");
        let mut submitted = false;
        for event in events {
            match *event {
                UiEvent::Click { node } if Some(node) == cancel => {
                    self.close_count(ui, true);
                    return None;
                }
                UiEvent::Click { node } if Some(node) == ok => submitted = true,
                UiEvent::Submit { node } if node == count.entry => submitted = true,
                _ => {}
            }
        }
        if !submitted {
            return None;
        }
        let value = ui
            .window(count.window)?
            .tree
            .node(count.entry)?
            .text
            .as_ref()?
            .parse()
            .ok()?;
        (value != 0).then_some(value)
    }

    pub fn close_count(&mut self, ui: &mut WindowManager, cancel: bool) {
        if let Some(count) = self.count.take() {
            ui.hide(count.window);
            if cancel {
                self.return_hand();
            }
        }
    }
}

pub(crate) fn count_dialog_above(profile: &Profile) -> i32 {
    profile.int("iwn.count_dialog.above").unwrap_or(80) as i32
}

pub(crate) fn place_count_dialog(
    ui: &mut WindowManager,
    owner: WindowId,
    dialog: WindowId,
    above: i32,
) -> bool {
    let Some([l, t, r, b]) = ui.window(owner).map(|window| window.rect()) else {
        return false;
    };
    let Some([dl, dt, dr, db]) = ui.window(dialog).map(|window| window.rect()) else {
        return false;
    };
    let centre = |left: i32, right: i32| ((i64::from(left) + i64::from(right)).div_euclid(2)) as i32;
    let above = ui.scale().pixels(above);
    ui.move_to(
        dialog,
        [
            centre(l, r).saturating_sub(dr.saturating_sub(dl) / 2),
            centre(t, b)
                .saturating_sub(db.saturating_sub(dt) / 2)
                .saturating_sub(above),
        ],
    );
    true
}

#[derive(Debug)]
pub struct CountPrompt {
    pub owner: WindowId,
    pub money: bool,
    pub start: Option<u64>,
    pub available: u64,
    pub above: Option<i32>,
    pub icon: Option<ItemInst>,
}

#[derive(Debug)]
pub enum Gesture {
    None,
    Picked,
    Drop(Hand),
    Right(Cell, ItemInst),
}

pub fn apply(slots: &mut Places, changes: Changes) {
    for (at, item) in changes {
        if let Some(item) = item {
            slots.insert(at, item);
        } else {
            slots.remove(&at);
        }
    }
}

pub fn visible(ui: &WindowManager, id: WindowId) -> bool {
    ui.window(id).is_some_and(|window| window.visible())
}

/// UIS-020 (Q-2594): the front-most window under `point` whose name `eligible` accepts, by the mouse walk's own
/// order and hit test ([WindowManager::window_at]): a window made of parts holds `point` only over a shown part, and a
/// control the pointer passes through does not count.
pub fn window_at(
    ui: &WindowManager,
    point: CursorPosition,
    eligible: impl Fn(&str) -> bool,
) -> Option<WindowId> {
    ui.window_at(point, |window| eligible(window.name()))
}

#[derive(Debug)]
pub struct Data<'a> {
    pub profile: &'a Profile,
    pub item_profile: Option<&'a ItemProfile>,
    pub tables: &'a BTreeMap<String, Table>,
    pub catalog: &'a Catalog,
    pub language: &'a str,
    pub player: &'a Player,
    pub rows: &'a Rows,
    pub options: &'a Options<'a>,
}

#[derive(Debug, Default)]
pub struct Player {
    pub(crate) familiar_records: BTreeMap<u64, crate::session::m13::FamiliarRecord>,
    pub level: u16,
    pub race: u16,
    pub class: u16,
    pub nation: u8,
    pub form: u32,
    pub disarmed: bool,
    pub title: Option<u16>,
    pub hp: u32,
    /// The own character is dead: a `Death` came and no `Respawn` since. Rules refusing a dead character test this,
    /// not `hp` (HUD-170, Q-2308).
    pub dead: bool,
    pub stats: BTreeMap<u16, i32>,
    /// The character inputs of ISV-140's shared `item_check_values` beyond the fields above.
    pub(crate) checks: super::checks::CheckInputs,
}

impl Data<'_> {
    pub fn item(&self, number: u32) -> Option<ItemView<'_>> {
        let profile = self.item_profile?;
        let rows = resolve_rows(
            self.tables.get(items::ITEMS)?,
            self.tables.get(items::ITEM_VARIANTS),
            profile.variant_divisor(),
            profile.missing_variant_uses_base(),
            number,
        )?;
        Some(rows.view(profile, number))
    }

    pub fn integer(&self, key: &str, default: u32) -> u32 {
        self.profile
            .int(key)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(default)
    }

    pub fn fail_colour(&self) -> u32 {
        self.integer("iwn.fail_colour", 0xffff3b3b)
    }

    pub fn sound_id(&self, id: u32) -> Option<&str> {
        if id == 0 {
            return None;
        }
        match self.tables.get("sound")?.get(id)?.get("asset")? {
            Column::Asset(asset) => Some(asset),
            _ => None,
        }
    }

    pub fn money_sound(&self) -> Option<String> {
        self.sound_id(self.integer("iwn.sound_money", 0))
            .map(str::to_owned)
    }

    pub fn repair_sound(&self) -> Option<String> {
        self.sound_id(self.integer("iwn.sound_repair", 0))
            .map(str::to_owned)
    }

    pub fn item_sound(&self, ui: &WindowManager, window: WindowId, item: &ItemInst) -> Option<String> {
        let name = ui.window(window)?.name();
        self.sound_for_item(ui, Some(window), name, item)
    }

    pub(super) fn sound_for_item(
        &self,
        ui: &WindowManager,
        window: Option<WindowId>,
        name: &str,
        item: &ItemInst,
    ) -> Option<String> {
        let context = self.context(item, name);
        match self
            .rows
            .sounds
            .iter()
            .find(|row| self.matches(&row.when, &context))
        {
            Some(row) => self.sound_id(row.sound).map(str::to_owned),
            None => {
                let tree = &ui.window(window?)?.tree;
                tree.node(tree.root()?)?.sounds.click.clone()
            }
        }
    }

    fn localized(&self, id: &str) -> Option<Resolved<'_>> {
        let language = self.language.to_ascii_lowercase();
        let default = cs_profile::engine::fonts::default_language(self.profile).to_ascii_lowercase();
        self.catalog
            .get(&language, id)
            .or_else(|| self.catalog.get(&default, id))
            .or_else(|| {
                builtin_english(id).map(|text| Resolved {
                    language: "en",
                    text: text.into(),
                })
            })
    }

    pub fn text(&self, id: &str, args: &[(&str, Format<'_>)]) -> Option<String> {
        crate::hud::arguments::check_kinds(id, args);
        let text = self.localized(id)?;
        Some(Formatter::new(text.language).format(&text.text, |name| {
            args.iter()
                .find_map(|(key, value)| (*key == name).then_some(*value))
        }))
    }

    /// STR-012 with specs/32 `Args` (Q-1721): the detail's values take the names its key declares.
    pub fn detail_text(&self, detail: &ItemDetail) -> String {
        let id = detail.text.as_str();
        let mut values = crate::hud::arguments::Positional::new(self.profile, self.catalog, id, &detail.args);
        let text = if builtin_english(id).is_some() {
            self.localized(id)
        } else {
            None
        }
        .unwrap_or_else(|| self.catalog.resolve(self.language, id));
        Formatter::new(text.language).format(&text.text, |name| {
            values
                .get(name)
                .map(|arg| Format::Text(self.catalog.argument(self.language, arg)))
        })
    }

    pub(crate) fn failure_text(
        &self,
        request_name: Option<&str>,
        code: ItemCode,
        detail: Option<&ItemDetail>,
    ) -> Option<String> {
        if let Some(detail) = detail {
            return Some(self.detail_text(detail));
        }
        let code = code.name();
        if let Some(request) = request_name {
            let scoped = code
                .and_then(|code| self.text(&format!("items.code.{request}.{code}"), &[]))
                .or_else(|| self.text(&format!("items.code.{request}"), &[]));
            if scoped.is_some() {
                return scoped;
            }
        }
        self.text(&format!("items.code.{}", code?), &[])
    }

    pub fn money(&self, money: u64) -> String {
        let template = money_template(self.profile, self.catalog, self.language);
        Formatter::new(self.language).format(&template.text, |name| {
            (name == "money").then_some(Format::UInt(money))
        })
    }

    pub fn carried_money(&self, copy: &Copy) -> String {
        if copy.money_known {
            self.money(copy.money)
        } else {
            String::new()
        }
    }

    pub fn carried_weight(&self, copy: &Copy) -> String {
        if copy.weight_known {
            self.weight(copy.weight, copy.capacity)
        } else {
            String::new()
        }
    }

    pub fn weight(&self, weight: u32, capacity: u32) -> String {
        let (divisor, decimals) = weight_scale(self.profile);
        let template = weight_template(self.profile, self.catalog, self.language);
        Formatter::new(self.language)
            .with_default_float_precision(decimals)
            .format(&template.text, |name| {
                let value = match name {
                    "weight" => weight,
                    "capacity" => capacity,
                    _ => return None,
                };
                Some(Format::Float(f64::from(value) / divisor))
            })
    }

    pub fn money_colour(&self, amount: u64) -> u32 {
        self.rows
            .money_colours
            .iter()
            .find(|row| row.at_least.0.is_some_and(|n| n <= amount))
            .map_or(0xffffffff, |row| row.colour)
    }

    pub fn state(&self, inst: &ItemInst) -> Option<cs_formats::table::RowRef<'_>> {
        self.tables.get("item_states")?.get(u32::from(inst.state))
    }

    pub fn is_worn(&self, id: u8) -> bool {
        match self.tables.get("inventory_areas") {
            Some(table) => matches!(
                table.get(u32::from(id)).and_then(|row| row.get("kind")),
                Some(Column::Enum { name: "worn", .. })
            ),
            // ISV-010 defines area 0 as worn for an empty profile.
            None => id == 0,
        }
    }

    pub fn matches(&self, condition: &str, context: &impl Context) -> bool {
        condition.is_empty()
            || self
                .profile
                .item_conditions()
                .get(condition)
                .is_some_and(|rule| rule.evaluate(context))
    }

    pub fn context<'a>(&'a self, inst: &'a ItemInst, name: &'a str) -> ItemContext<'a> {
        ItemContext {
            data: self,
            inst,
            view: self.item(inst.item),
            name,
            worn: false,
            area: None,
            slot: None,
            requirement_failed: false,
            holds_character: false,
            checks: std::cell::OnceCell::new(),
        }
    }

    /// IWN-006: the count string of a cell of `window` holding `item`; `as_opened` says whether the cell is still
    /// as the window's opening filled it, which the `opening` rows need (Q-2247).
    pub fn count(&self, item: &ItemInst, window: &str, role: CellRole, as_opened: bool) -> Option<u32> {
        u32::try_from(self.count_total(item, window, role, u64::from(item.count), as_opened)?).ok()
    }

    pub(crate) fn count_total(
        &self,
        item: &ItemInst,
        window: &str,
        role: CellRole,
        total: u64,
        as_opened: bool,
    ) -> Option<u64> {
        let context = self.context(item, window);
        let row = self.rows.count_rules.iter().find(|row| {
            (as_opened || !row.opening)
                && (row.windows.is_empty() || row.windows.iter().any(|name| name == window))
                && (row.roles.is_empty() || row.roles.contains(&role))
                && self.matches(&row.when, &context)
        })?;
        let count = match row.show {
            CountDisplay::Count => total,
            CountDisplay::Durability => u64::from(item.durability),
            CountDisplay::None => return None,
        };
        (count
            > u64::from(
                row.hide_at_most
                    .unwrap_or_else(|| self.integer("iwn.count_hide_at_most", 1)),
            ))
        .then_some(count)
    }

    pub fn draw_icon(
        &self,
        list: &mut UiDrawList,
        item: &ItemInst,
        window: &str,
        rect: [f32; 4],
        disabled: bool,
    ) {
        self.draw_cell_icon(list, item, window, None, rect, disabled);
    }

    pub(super) fn draw_cell_icon(
        &self,
        list: &mut UiDrawList,
        item: &ItemInst,
        window: &str,
        role: Option<CellRole>,
        rect: [f32; 4],
        disabled: bool,
    ) {
        let context = self.context(item, window);
        let icon = context
            .view
            .and_then(|view| view.get("icon"))
            .and_then(|value| value.as_asset())
            .or(self.options.icon_missing);
        let Some(id) = icon else { return };
        let quad = UiQuad {
            rect,
            texture: UiTexture::MappedAsset {
                id: id.into(),
                angle: 0.0,
            },
            uv: self.options.icon_uv,
            colour: 0xffffffff,
            filter: UiFilter::Point,
        };
        #[cfg(feature = "dev")]
        crate::capture::observe_item_icon(window, rect, &quad);
        list.quads.push(quad);
        let rule = self.rows.tints.iter().find(|row| {
            (row.windows.is_empty() || row.windows.iter().any(|name| name == window))
                && (row.roles.is_empty() || role.is_some_and(|role| row.roles.contains(&role)))
                && self.matches(&row.when, &context)
        });
        let state = self.state(item).and_then(|row| match row.get("tint") {
            Some(Column::UInt(colour)) => u32::try_from(colour).ok(),
            _ => None,
        });
        for colour in [
            rule.map(|row| row.colour),
            state,
            disabled.then(|| self.integer("iwn.tint_disabled", 0xa0282828)),
        ]
        .into_iter()
        .flatten()
        .filter(|&colour| colour != 0)
        {
            list.quads.push(UiQuad {
                rect,
                texture: UiTexture::Solid,
                uv: [0.0; 4],
                colour,
                filter: UiFilter::Point,
            });
        }
    }
}

#[derive(Debug)]
pub struct ItemContext<'a> {
    pub data: &'a Data<'a>,
    pub inst: &'a ItemInst,
    pub view: Option<ItemView<'a>>,
    pub name: &'a str,
    pub worn: bool,
    pub area: Option<u8>,
    pub slot: Option<u16>,
    pub requirement_failed: bool,
    pub holds_character: bool,
    /// The item's `item_check_values`, run once on the first `check.*` read.
    checks: std::cell::OnceCell<Option<cs_script::Value>>,
}

pub fn item_value(value: ItemValue<'_>) -> Option<Value<'_>> {
    Some(match value {
        ItemValue::Null => Value::Null,
        ItemValue::Bool(value) => Value::Bool(value),
        ItemValue::Int(value) => Value::Int(value.into()),
        ItemValue::UInt(value) => Value::Int(value.into()),
        ItemValue::F32(value) => Value::Float(value.into()),
        ItemValue::F64(value) => Value::Float(value),
        ItemValue::Str(name)
        | ItemValue::Text(name)
        | ItemValue::Asset(name)
        | ItemValue::Enum { name, .. } => Value::Name(name),
        ItemValue::Flags(flags) => Value::List(flags.names().map(Value::Name).collect()),
        ItemValue::List(list) => {
            Value::List(list.into_iter().map(Value::from_column).collect::<Option<_>>()?)
        }
    })
}

impl ItemContext<'_> {
    pub fn flagged(&self, flag: &str) -> bool {
        let item = self.view.is_some_and(|view| {
            view.get(flag) == Some(ItemValue::Bool(true))
                || matches!(view.get("flags"), Some(ItemValue::Flags(flags)) if flags.contains(flag))
        });
        item || matches!(self.data.state(self.inst).and_then(|row| row.get("flags")),
            Some(Column::Flags(flags)) if flags.names().any(|name| name == flag))
    }
}

impl Context for ItemContext<'_> {
    fn value(&self, field: &str) -> Option<Value<'_>> {
        let number = |n: i128| Some(Value::Int(n));
        let player = self.data.player;
        match field {
            "ctx" => Some(Value::Name(self.name)),
            "number" => number(self.inst.item.into()),
            "count" => number(self.inst.count.into()),
            "durability" => number(self.inst.durability.into()),
            "state" => number(self.inst.state.into()),
            "slot" => number(self.slot?.into()),
            "area" => number(self.area?.into()),
            "worn" => Some(Value::Bool(self.worn)),
            "holds_character" => Some(Value::Bool(self.holds_character)),
            "familiar.level" | "familiar.kind" | "familiar.satiety" => {
                let record = player.familiar_records.get(&self.inst.serial)?;
                number(i128::from(match field {
                    "familiar.level" => record.level,
                    "familiar.kind" => record.kind,
                    _ => record.satiety,
                }))
            }
            "requirement_failed" => Some(Value::Bool(self.requirement_failed)),
            "player.level" => number(player.level.into()),
            "player.race" => number(player.race.into()),
            "player.class" => number(player.class.into()),
            "player.nation" => number(player.nation.into()),
            "player.form" => number(player.form.into()),
            "player.mark.disarmed" => Some(Value::Bool(player.disarmed)),
            "player.rank" => number(0),
            "player.title" => number(player.title?.into()),
            // As the server's `load_checks`: a number from the shared rule, else null (ISV-081).
            name if let Some(key) = name.strip_prefix("check.") => Some(
                self.checks
                    .get_or_init(|| self.data.item_check_values(self.inst))
                    .as_ref()
                    .and_then(|checks| checks.field(key))
                    .and_then(|value| value.as_real())
                    .map_or(Value::Null, Value::Float),
            ),
            name if name.starts_with("player.") => {
                let id = table_id(self.data.tables.get("stats")?, name.strip_prefix("player.")?)?;
                number((*player.stats.get(&id)?).into())
            }
            name if name.starts_with("prop.") => {
                let id = table_id(self.data.tables.get("item_props")?, name.strip_prefix("prop.")?)?;
                self.inst
                    .props
                    .iter()
                    .find(|prop| prop.id == id)
                    .map(|prop| Value::Int(prop.value.into()))
            }
            _ => item_value(self.view?.get(field)?),
        }
    }

    fn has(&self, field: &str, flag: &str) -> bool {
        if field == "flags" {
            self.flagged(flag)
        } else {
            matches!(self.value(field), Some(Value::List(flags)) if flags.contains(&Value::Name(flag)))
        }
    }
}

fn table_id(table: &Table, name: &str) -> Option<u16> {
    table.rows().find_map(|row| match (row.key(), row.get("key")) {
        (cs_formats::table::KeyRef::U32(id), Some(Column::Str(key))) if key == name => u16::try_from(id).ok(),
        _ => None,
    })
}

pub fn hit(rect: Rect, cursor: CursorPosition) -> bool {
    cs_ui::placement::contains_exclusive(rect, cursor)
}

/// IWN-008's weight scale, also used by IWN-031's `{weight}` and `{capacity}` (Q-2057): the divisor
/// `iwn.weight_divisor` (at least 1) and the decimals `iwn.weight_decimals` (at most 3).
pub(crate) fn weight_scale(profile: &Profile) -> (f64, usize) {
    let int = |key: &str, default: u32| {
        profile
            .int(key)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(default)
    };
    (
        f64::from(int("iwn.weight_divisor", 1).max(1)),
        int("iwn.weight_decimals", 0).min(3) as usize,
    )
}

#[cfg(test)]
mod tests {
    use cs_formats::strings::{self, Catalog};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    use super::*;

    fn profile(items: &str) -> Profile {
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='money-fixture'\nversion='1.0.0'\nprofile_api='3.0'")
            .with("profile/ui/items.toml", items)
            .with(
                "strings/en/items.toml",
                "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n[items.count]\nquantity = 'Quantity'",
            );
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn texts(profile: &Profile, catalog: &Catalog, language: &str) -> (String, String) {
        let rows = Rows::from_profile(profile);
        let options = Options::from_profile(profile);
        let data = Data {
            profile,
            item_profile: None,
            tables: &BTreeMap::new(),
            catalog,
            language,
            player: &Player::default(),
            rows: &rows,
            options: &options,
        };
        (data.money(1_234_567), data.weight(1_234, 5_000))
    }

    // STR-012, Q-1721: an `ItemDetail`'s values take the names its key declares, not the text's order.
    #[test]
    fn str_012_q1721_item_detail_values_take_declared_names() {
        let table =
            strings::parse_source("en", "report", b"report.new = '{reporter} reported {name}.'").unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/report.csstr", strings::write(&table).unwrap())
            .unwrap();
        let profile = profile("");
        let rows = Rows::from_profile(&profile);
        let options = Options::from_profile(&profile);
        let data = Data {
            profile: &profile,
            item_profile: None,
            tables: &BTreeMap::new(),
            catalog: &catalog,
            language: "en",
            player: &Player::default(),
            rows: &rows,
            options: &options,
        };
        let detail = ItemDetail {
            text: "report.new".parse().unwrap(),
            args: vec!["A".into(), "B".into()],
        };
        assert_eq!(data.detail_text(&detail), "B reported A.");
    }

    // STR-005A, Q-1722: an `ItemDetail`'s values take its package key's declared order, `[b, a]` here.
    #[test]
    fn str_005a_q1722_item_detail_values_take_package_declaration() {
        let table = strings::parse_source(
            "en",
            "detail",
            b"detail.pair = { text = '{a} after {b}.', args = ['b', 'a'] }",
        )
        .unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/detail.csstr", strings::write(&table).unwrap())
            .unwrap();
        let profile = profile("");
        let rows = Rows::from_profile(&profile);
        let options = Options::from_profile(&profile);
        let data = Data {
            profile: &profile,
            item_profile: None,
            tables: &BTreeMap::new(),
            catalog: &catalog,
            language: "en",
            player: &Player::default(),
            rows: &rows,
            options: &options,
        };
        let detail = ItemDetail {
            text: "detail.pair".parse().unwrap(),
            args: vec!["X".into(), "Y".into()],
        };
        assert_eq!(data.detail_text(&detail), "Y after X.");
    }

    // IWN-008, Q-1556: the default string IDs render IWN-008's templates exactly as the literal templates did.
    #[test]
    fn q1556_iwn_008_default_money_and_weight_texts_render_as_before() {
        let catalog = Catalog::new("en").unwrap();
        let plain = profile("");
        let before = Formatter::new("en").format("{money:int:grouped}", |_| Some(Format::UInt(1_234_567)));
        assert_eq!(texts(&plain, &catalog, "en"), (before, "1234 / 5000".into()));
        let scaled = profile("[iwn]\nweight_divisor = 10\nweight_decimals = 1");
        assert_eq!(texts(&scaled, &catalog, "en").1, "123.4 / 500.0");
    }

    // IWN-008, Q-1556: a profile string named by either key is used, with its placeholders filled as before.
    #[test]
    fn q1556_iwn_008_profile_strings_override_money_and_weight_texts() {
        let source = "items.purse = 'Purse {money:int}'\nitems.load = '{weight:float:2} of {capacity}'";
        let table = strings::parse_source("en", "items", source.as_bytes()).unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/items.csstr", strings::write(&table).unwrap())
            .unwrap();
        let profile = profile(
            "[iwn]\nmoney_text = 'items.purse'\nweight_text = 'items.load'\nweight_divisor = 10\nweight_decimals = 1",
        );
        assert_eq!(
            texts(&profile, &catalog, "en"),
            ("Purse 1234567".into(), "123.40 of 500.0".into())
        );
    }

    // IWN-009: the first `iwn.money_colours` row whose `at_least` is at most the amount gives the colour;
    // without a match, or with no rows, the amount is white.
    #[test]
    fn iwn_009_money_colour_takes_the_first_row_at_or_below_the_amount() {
        let catalog = Catalog::new("en").unwrap();
        let colour = |items: &str, amount: u64| {
            let profile = profile(items);
            let rows = Rows::from_profile(&profile);
            let options = Options::from_profile(&profile);
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &BTreeMap::new(),
                catalog: &catalog,
                language: "en",
                player: &Player::default(),
                rows: &rows,
                options: &options,
            };
            data.money_colour(amount)
        };
        assert_eq!(colour("", 1_000_000), 0xffff_ffff);
        let rows = "[iwn]\nmoney_colours = [{ at_least = 1000, colour = 0xff00ff00 }, { at_least = 10, colour = 0xff0000ff }]";
        assert_eq!(colour(rows, 9), 0xffff_ffff);
        assert_eq!(colour(rows, 10), 0xff00_00ff);
        assert_eq!(colour(rows, 999), 0xff00_00ff);
        assert_eq!(colour(rows, 1000), 0xff00_ff00);
        assert_eq!(colour(rows, u64::MAX), 0xff00_ff00);
    }

    // IWN-028: an `InventoryUpdate`'s `reason: wear` notice (`items.worn_out`, `items.broken`) prints as an
    // information line in `iwn.fail_colour`; a change to durability 0 without a notice prints nothing.
    #[test]
    fn iwn_028_wear_notices_print_in_the_fail_colour_and_durability_zero_alone_prints_nothing() {
        use crate::session::messages::{InventoryReason, ItemDetail, ItemInst, Pos, SlotChange};
        let source = "items.worn_out = '{item} wore out'\nitems.broken = '{item} broke'";
        let table = strings::parse_source("en", "items", source.as_bytes()).unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/items.csstr", strings::write(&table).unwrap())
            .unwrap();
        let registry = cs_formats::layout::registry::read(b"").unwrap();
        let mut ui = WindowManager::new(registry, [100, 100], Default::default()).unwrap();
        let update = |notice: Option<(&str, &str)>| ServerMessage::InventoryUpdate {
            reason: InventoryReason::Wear,
            changes: vec![SlotChange {
                pos: Pos { area: 0, index: 1 },
                inst: Some(ItemInst {
                    serial: 5,
                    item: 9,
                    count: 1,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                }),
            }],
            money: None,
            weight: None,
            areas: None,
            notice: notice.map(|(text, arg)| ItemDetail {
                text: text.parse().unwrap(),
                args: vec![arg.into()],
            }),
        };
        for (items, fail) in [
            ("", 0xffff_3b3b),
            ("[iwn]\nfail_colour = 0xff102030", 0xff10_2030),
        ] {
            let profile = profile(items);
            let rows = Rows::from_profile(&profile);
            let options = Options::from_profile(&profile);
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &BTreeMap::new(),
                catalog: &catalog,
                language: "en",
                player: &Player::default(),
                rows: &rows,
                options: &options,
            };
            let mut core = Core::default();
            core.observe(&mut ui, &data, &update(None), None);
            assert!(core.notices.is_empty(), "durability 0 alone prints nothing");
            core.observe(&mut ui, &data, &update(Some(("items.worn_out", "Shield"))), None);
            core.observe(&mut ui, &data, &update(Some(("items.broken", "Shield"))), None);
            let lines: Vec<_> = core
                .notices
                .iter()
                .map(|notice| (notice.text.as_str(), notice.colour))
                .collect();
            assert_eq!(lines, [("Shield wore out", fail), ("Shield broke", fail)]);
        }
    }

    // IWN-097 (Q-1932): an `InventoryUpdate` that changes the carried money with a reason `iwn.money_lines.reasons`
    // lists prints one line, `items.money.gained` in the gain colour or `items.money.lost` in the loss colour, with
    // the absolute change as `{amount}`. An unlisted reason, no change, no money field, a money total not yet known
    // or the default (no reasons) print nothing.
    #[test]
    fn q1932_iwn_097_listed_money_changes_print_one_gain_or_loss_line() {
        use crate::session::messages::InventoryReason;
        let source =
            "items.money.gained = 'Gained {amount} coins.'\nitems.money.lost = 'Lost {amount} coins.'";
        let table = strings::parse_source("en", "items", source.as_bytes()).unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/items.csstr", strings::write(&table).unwrap())
            .unwrap();
        let registry = cs_formats::layout::registry::read(b"").unwrap();
        let mut ui = WindowManager::new(registry, [100, 100], Default::default()).unwrap();
        let update = |reason, money| ServerMessage::InventoryUpdate {
            reason,
            changes: Vec::new(),
            money,
            weight: None,
            areas: None,
            notice: None,
        };
        let mut lines = |items: &str, known: bool, steps: &[(InventoryReason, Option<u64>)]| {
            let profile = profile(items);
            let rows = Rows::from_profile(&profile);
            let options = Options::from_profile(&profile);
            let data = Data {
                profile: &profile,
                item_profile: None,
                tables: &BTreeMap::new(),
                catalog: &catalog,
                language: "en",
                player: &Player::default(),
                rows: &rows,
                options: &options,
            };
            let mut core = Core::default();
            core.copy.money = 1_000;
            core.copy.money_known = known;
            for &(reason, money) in steps {
                core.observe(&mut ui, &data, &update(reason, money), None);
            }
            core.notices
                .iter()
                .map(|notice| (notice.text.clone(), notice.colour))
                .collect::<Vec<_>>()
        };
        let listed = "[iwn.money_lines]\nreasons = ['seal', 'fee']\ngain_colour = 0xff6565ff\nloss_colour = 0xffff3b3b";
        assert_eq!(
            lines(
                listed,
                true,
                &[
                    (InventoryReason::Seal, Some(0)),
                    (InventoryReason::Fee, Some(250)),
                    (InventoryReason::Buy, Some(100)),
                    (InventoryReason::Seal, Some(100)),
                    (InventoryReason::Fee, None),
                    (InventoryReason::Unknown(200), Some(7)),
                ],
            ),
            [
                ("Lost 1000 coins.".to_owned(), 0xffff_3b3b),
                ("Gained 250 coins.".to_owned(), 0xff65_65ff),
            ]
        );
        // A money total the client does not know yet has no change to print.
        assert!(lines(listed, false, &[(InventoryReason::Seal, Some(0))]).is_empty());
        // The default lists no reasons; a listed reason prints in white by default.
        assert!(lines("", true, &[(InventoryReason::Seal, Some(0))]).is_empty());
        assert_eq!(
            lines(
                "[iwn.money_lines]\nreasons = ['quest']",
                true,
                &[(InventoryReason::Quest, Some(1_500))]
            ),
            [("Gained 500 coins.".to_owned(), 0xffff_ffff)]
        );
    }
}
