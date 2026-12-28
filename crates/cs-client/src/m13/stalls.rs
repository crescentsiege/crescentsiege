//! MCH-001 stall windows and MCH-002 diagnostic cells.

use cs_profile::Profile;

use super::{field, string};

pub(super) fn resolve_control(
    window: &str,
    profile: &Profile,
    tree: &cs_ui::tree::UiTree,
    canonical: &str,
    kind: super::Kind,
) -> Option<cs_ui::NodeId> {
    super::resolve_control("mch.windows", window, profile, tree, canonical, kind)
}

use std::collections::BTreeMap;

use cs_formats::strings::format::{Formatter, Value};
use cs_profile::engine::{
    hud::{Action, ActionArgument},
    items_ui::CellRole,
};
use cs_ui::{
    UiFrame,
    input::{CursorPosition, NamedKey},
    windows::WindowId,
};

use crate::{
    front::FrontRuntime,
    items::{
        core::{self, Core, Place},
        moves,
    },
    session::{
        m13::{ClientMessage as Request, StallOwnPlace, StallPlace, StallState},
        messages::{ChatChannel, ClientMessage, EntityId, ItemCode, ItemDetail, ItemInst, ServerMessage},
    },
};

use super::merchant_ui::{
    Dialog, Effect, Merchants, Pending, QUIT, STALL_CONFIRM, Ui, arguments, clicked, code_row, colour,
    field_float, field_int, fits_weight, item_name, key, listing, row_notice, submitted,
};

const SETUP: &str = "stall_setup";
const BUY: &str = "stall_buy";
const ADVERT: &str = "stall_advert";

#[derive(Debug)]
pub(super) struct Stalls {
    state: StallState,
    closing: bool,
    places: Vec<StallOwnPlace>,
    pub(super) signs: BTreeMap<EntityId, Sign>,
    title: String,
    advert: String,
    advert_due: f64,
    advert_interval: f64,
    pub(super) browse_activity: f64,
    browse_idle: f64,
    browse_owner: Option<EntityId>,
    browse_open: bool,
    browse: Vec<StallPlace>,
    pub(super) board: Option<Board>,
    pub(super) styles: BTreeMap<u8, Style>,
    pub(super) board_when: String,
    pub(super) board_range: f32,
    pub(super) board_raise: f32,
    pub(super) view_radius: f32,
    pub(super) view_margin: f32,
    pub(super) view_height: Option<f32>,
    /// The total and money last written to the setup window's optional texts (MCH-001, Q-2472).
    setup_texts: Option<(u64, Option<u64>)>,
}

#[derive(Debug)]
pub(super) struct Sign {
    pub style: u8,
    pub title: String,
    pub items: Vec<u32>,
    pub counter: Option<super::stall_display::Counter>,
}

#[derive(Debug)]
pub(super) struct Style {
    pub model: Option<String>,
    pub offset: f32,
    pub board: String,
    pub board_gap: i32,
    pub board_cells: usize,
}

#[derive(Debug)]
pub(super) struct Board {
    pub owner: EntityId,
    pub window: String,
    pub items: Vec<u32>,
    pub own: bool,
}

#[derive(Debug)]
pub(super) struct Order {
    item: ItemInst,
    place: u8,
    bag: Place,
    count: u32,
    price: u64,
    owner: Option<EntityId>,
}

#[derive(Debug)]
pub(super) struct Purchase {
    item: u32,
    count: u32,
    total: u64,
}

impl Stalls {
    pub fn new(profile: &Profile) -> Self {
        let styles = profile
            .list("mch.stall.styles")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                Some((
                    u8::try_from(field_int(row, "style")?).ok()?,
                    Style {
                        model: field(row, "model").and_then(string).map(str::to_owned),
                        offset: field_float(row, "offset").unwrap_or(0.8) as f32,
                        board: field(row, "board")
                            .and_then(string)
                            .unwrap_or_default()
                            .to_owned(),
                        board_gap: field_int(row, "board_gap").unwrap_or(20) as i32,
                        board_cells: field_int(row, "board_cells").unwrap_or(4) as usize,
                    },
                ))
            })
            .collect();
        Self {
            state: StallState::None,
            closing: false,
            places: Vec::new(),
            signs: BTreeMap::new(),
            title: String::new(),
            advert: String::new(),
            advert_due: 0.0,
            advert_interval: profile.float("mch.stall.advert_interval").unwrap_or(0.0),
            browse_activity: 0.0,
            browse_idle: profile.float("mch.stall.browse_idle").unwrap_or(0.0),
            browse_owner: None,
            browse_open: false,
            browse: Vec::new(),
            board: None,
            styles,
            board_when: profile.str("mch.stall.board_when").unwrap_or("true").into(),
            board_range: profile.float("mch.stall.board_range").unwrap_or(10.0) as f32,
            board_raise: profile.float("mch.stall.board_raise").unwrap_or(0.1) as f32,
            view_radius: profile.float("mch.stall.view_radius").unwrap_or_default() as f32,
            view_margin: profile.float("mch.stall.view_margin").unwrap_or_default() as f32,
            view_height: profile.float("mch.stall.view_height").map(|height| height as f32),
            setup_texts: None,
        }
    }

    /// MCH-001 (Q-2472): the sum of price × count over the filled stall places.
    fn setup_total(&self, core: &Core) -> u64 {
        self.places
            .iter()
            .filter(|place| self.own_item(core, place.place.into()).is_some())
            .fold(0, |total: u64, place| {
                total.saturating_add(place.price.saturating_mul(u64::from(place.count)))
            })
    }

    pub fn setting_up(&self) -> bool {
        self.state == StallState::SettingUp
    }

    pub fn merchant(&self, owner: EntityId) -> bool {
        self.signs.contains_key(&owner)
    }

    pub fn style(&self, style: u8) -> Option<&Style> {
        self.styles.get(&style).or_else(|| self.styles.get(&0))
    }

    pub fn staged(&self, core: &Core, at: Place) -> Option<ItemInst> {
        let mut item = core.copy.slots.get(&at)?.clone();
        for place in &self.places {
            if core::place(place.at) == at && place.serial == item.serial {
                item.count = item.count.saturating_sub(place.count);
            }
        }
        (item.count != 0).then_some(item)
    }

    pub fn own_item(&self, core: &Core, index: u16) -> Option<ItemInst> {
        let place = self.places.iter().find(|place| u16::from(place.place) == index)?;
        let mut item = core.copy.slots.get(&core::place(place.at))?.clone();
        if item.serial != place.serial {
            return None;
        }
        item.count = place.count;
        Some(item)
    }

    pub fn browse_item(&self, index: u16) -> Option<&ItemInst> {
        Some(
            &self
                .browse
                .iter()
                .find(|place| u16::from(place.place) == index)?
                .inst,
        )
    }

    pub fn price(&self, window: &str, index: u16) -> Option<u64> {
        if window == SETUP {
            self.places
                .iter()
                .find(|place| u16::from(place.place) == index)
                .map(|place| place.price)
        } else {
            self.browse
                .iter()
                .find(|place| u16::from(place.place) == index)
                .map(|place| place.price)
        }
    }

    pub fn board_item(&self, core: &Core, index: u16) -> Option<ItemInst> {
        let board = self.board.as_ref()?;
        let &item = board.items.get(usize::from(index)).filter(|&&item| item != 0)?;
        if board.own
            && let Some(inst) = self
                .places
                .iter()
                .filter_map(|place| self.own_item(core, place.place.into()))
                .find(|inst| inst.item == item)
        {
            return Some(inst);
        }
        Some(listing(item, 1, 0))
    }

    pub fn board_price(&self, core: &Core, item: u32) -> Option<u64> {
        if !self.board.as_ref()?.own {
            return None;
        }
        let mut prices = self
            .places
            .iter()
            .filter(|place| {
                self.own_item(core, place.place.into())
                    .is_some_and(|inst| inst.item == item)
            })
            .map(|place| place.price);
        let price = prices.next()?;
        prices.all(|other| other == price).then_some(price)
    }
}

impl Merchants {
    pub(super) fn show_setup(&mut self, ui: &mut Ui<'_, '_>, fresh: bool) {
        let Some(window) = ui.id(SETUP) else { return };
        if fresh {
            self.stalls.title.clear();
        }
        ui.windows.show(window, false);
        self.stalls.setup_texts = None;
        self.write_setup_texts(ui);
        if let Some(entry) = ui.control(SETUP, "edit_title") {
            ui.edit(
                window,
                entry,
                self.stalls.title.clone(),
                false,
                title_limit(ui.data.profile),
            );
        }
    }

    pub(super) fn reconcile_stall(&mut self, ui: &mut Ui<'_, '_>) {
        if self.stalls.setting_up()
            && !ui.visible(SETUP)
            && !matches!(self.pending, Some((_, Pending::Open | Pending::Start)))
        {
            self.close_own_stall(ui, true);
        }
        if self.stalls.browse_open
            && (!ui.visible(BUY)
                || self.stalls.browse_idle > 0.0
                    && ui.now >= self.stalls.browse_activity + self.stalls.browse_idle)
        {
            self.close_browse(ui, true);
        }
        if self.stalls.browse_open {
            ui.set_text(BUY, "text_money", ui.data.carried_money(&ui.core.copy));
        }
        if ui.visible(SETUP) {
            self.write_setup_texts(ui);
        }
    }

    /// MCH-001 (Q-2472): the setup window's optional `text_total` and `text_money`, both `int:grouped`, written on
    /// opening and whenever a place or the money changes. A layout without them is left as it is.
    fn write_setup_texts(&mut self, ui: &mut Ui<'_, '_>) {
        let copy = &ui.core.copy;
        let values = (
            self.stalls.setup_total(ui.core),
            copy.money_known.then_some(copy.money),
        );
        if self.stalls.setup_texts == Some(values) {
            return;
        }
        self.stalls.setup_texts = Some(values);
        let grouped = |value: u64| {
            Formatter::new(ui.data.language).format("{value:int:grouped}", |_| Some(Value::UInt(value)))
        };
        let (total, money) = (grouped(values.0), values.1.map(grouped).unwrap_or_default());
        ui.set_text(SETUP, "text_total", total);
        ui.set_text(SETUP, "text_money", money);
    }

    pub(super) fn close_own_stall(&mut self, ui: &mut Ui<'_, '_>, send: bool) {
        let was_open = ui.own.is_some_and(|id| self.stalls.signs.remove(&id).is_some());
        let was_active = was_open || self.stalls.state != StallState::None;
        self.stalls.state = StallState::None;
        self.stalls.closing = was_active && send;
        self.stalls.places.clear();
        self.stalls.advert.clear();
        if was_active {
            self.cancel_dialog(ui);
            for name in [SETUP, ADVERT] {
                if let Some(id) = ui.id(name) {
                    ui.windows.hide_immediately(id);
                }
            }
            self.close_browse(ui, false);
            ui.effects.push(Effect::Dismiss(QUIT));
            if send {
                ui.effects.push(Effect::Send(Request::StallClose));
            }
        }
        if was_open {
            if let Some(owner) = ui.own {
                self.forget_board(ui, owner);
            }
            timed_notice(ui, "items.stall.closed", &[]);
        }
    }

    fn forget_board(&mut self, ui: &mut Ui<'_, '_>, owner: EntityId) {
        if self
            .stalls
            .board
            .as_ref()
            .is_some_and(|board| board.owner == owner)
            && let Some(board) = self.stalls.board.take()
            && let Some(window) = ui.id(&board.window)
        {
            ui.windows.hide_immediately(window);
            ui.core.set_merchant_icons(window, BTreeMap::new());
        }
    }

    fn close_browse(&mut self, ui: &mut Ui<'_, '_>, send: bool) {
        if self.stalls.browse_owner.take().is_none() {
            return;
        }
        self.stalls.browse_open = false;
        self.stalls.browse.clear();
        self.cancel_dialog(ui);
        if let Some(id) = ui.id(BUY) {
            ui.windows.hide_immediately(id);
            ui.core.set_merchant_icons(id, BTreeMap::new());
        }
        if send {
            ui.effects.push(Effect::Send(Request::StallLeave));
        }
    }

    pub(super) fn observe_stall(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) {
        match message {
            ServerMessage::StallPlaces {
                state: StallState::None,
                ..
            } => self.close_own_stall(ui, false),
            ServerMessage::StallPlaces { state, places } => {
                // A delayed snapshot may follow a local close. The next open starts a new setup.
                if self.stalls.state != StallState::None || matches!(self.pending, Some((_, Pending::Open))) {
                    self.stalls.state = *state;
                    self.stalls.places.clone_from(places);
                }
            }
            ServerMessage::StallSign {
                owner,
                open: true,
                style,
                title,
                board,
            } => {
                if Some(*owner) == ui.own && self.stalls.closing {
                    return;
                }
                let initial = !self.stalls.merchant(*owner);
                let counter = self
                    .stalls
                    .signs
                    .get(owner)
                    .filter(|sign| sign.style == *style)
                    .and_then(|sign| sign.counter.clone());
                self.stalls.signs.insert(
                    *owner,
                    Sign {
                        style: *style,
                        title: title.clone(),
                        items: board.clone(),
                        counter,
                    },
                );
                if Some(*owner) == ui.own && initial {
                    self.stalls.state = StallState::Open;
                    if let Some(id) = ui.id(SETUP) {
                        ui.windows.hide_immediately(id);
                    }
                    self.stalls.advert.clone_from(title);
                    self.stalls.advert_due = ui.now;
                    timed_notice(ui, "items.stall.opened", &[]);
                }
            }
            ServerMessage::StallSign {
                owner, open: false, ..
            } if Some(*owner) == ui.own => self.close_own_stall(ui, false),
            ServerMessage::StallSign {
                owner, open: false, ..
            }
            | ServerMessage::EntityDespawn { id: owner, .. } => {
                self.stalls.signs.remove(owner);
                self.forget_board(ui, *owner);
                if self.stalls.browse_owner == Some(*owner) {
                    self.close_browse(ui, true);
                }
            }
            ServerMessage::StallContents {
                owner,
                open,
                code,
                title,
                places,
            } if self.stalls.browse_owner == Some(*owner) => {
                if *open {
                    let Some(window) = ui.id(BUY) else {
                        self.close_browse(ui, true);
                        return;
                    };
                    if !self.stalls.browse_open {
                        self.stalls.browse_activity = ui.now;
                        self.stalls.browse_open = true;
                        ui.windows.show(window, false);
                    }
                    self.stalls.browse.clone_from(places);
                    ui.set_text(BUY, "text_title", title.clone());
                } else {
                    if self.stalls.browse_open {
                        ui.code(*code, None);
                    } else {
                        self.browse_failure(ui, *code, None);
                    }
                    self.close_browse(ui, false);
                }
            }
            ServerMessage::StallSold {
                buyer,
                item,
                count,
                price,
                received,
            } => {
                let name = item_name(ui, *item);
                timed_notice(
                    ui,
                    "items.stall.sold",
                    &[
                        ("buyer", Value::Text(buyer)),
                        ("item", Value::Text(&name)),
                        ("count", Value::UInt((*count).into())),
                        ("price", Value::UInt(*price)),
                        ("received", Value::UInt(*received)),
                    ],
                );
            }
            ServerMessage::ZoneChange { .. } => {
                self.close_own_stall(ui, false);
                self.close_browse(ui, false);
                self.stalls.signs.clear();
            }
            _ => {}
        }
    }

    pub(super) fn stall_request_lost(&mut self, ui: &mut Ui<'_, '_>, pending: Pending) {
        match pending {
            Pending::Start if self.stalls.setting_up() => self.show_setup(ui, false),
            Pending::Browse(_) if !self.stalls.browse_open => self.close_browse(ui, false),
            Pending::Open if self.stalls.setting_up() => self.close_own_stall(ui, true),
            _ => {}
        }
    }

    pub(super) fn stall_result(
        &mut self,
        ui: &mut Ui<'_, '_>,
        pending: Pending,
        code: ItemCode,
        detail: Option<&ItemDetail>,
    ) {
        match pending {
            Pending::Open if code == ItemCode::Ok => {
                self.stalls.state = StallState::SettingUp;
                self.stalls.closing = false;
                self.show_setup(ui, true);
            }
            Pending::Open => {
                self.stalls.state = StallState::None;
                self.stalls.places.clear();
                if !ui
                    .data
                    .profile
                    .list("mch.stall.silent_codes")
                    .unwrap_or_default()
                    .iter()
                    .any(|name| string(name) == code.name())
                {
                    ui.code(code, detail);
                }
            }
            Pending::Add(item) if code != ItemCode::Ok => {
                if let Some(row) = add_failure(ui, &item, code) {
                    row_notice(ui, row);
                } else {
                    ui.code(code, detail);
                }
            }
            Pending::Start if code != ItemCode::Ok && self.stalls.setting_up() => {
                self.show_setup(ui, false);
                ui.code(code, detail);
            }
            Pending::Browse(owner) if code != ItemCode::Ok => {
                if self.stalls.browse_owner == Some(owner) {
                    self.browse_failure(ui, code, detail);
                    self.close_browse(ui, false);
                }
            }
            Pending::Buy(purchase) if code == ItemCode::Ok => {
                let name = item_name(ui, purchase.item);
                let value = ui.data.text(
                    "items.stall.bought",
                    &[
                        ("item", Value::Text(&name)),
                        ("count", Value::UInt(purchase.count.into())),
                        ("total", Value::UInt(purchase.total)),
                    ],
                );
                ui.notice(value, colour(ui.data.profile, "mch.notice_colour"), false);
            }
            _ => ui.code(code, detail),
        }
    }

    fn browse_failure(&self, ui: &mut Ui<'_, '_>, code: ItemCode, detail: Option<&ItemDetail>) {
        if code == ItemCode::Ok {
            return;
        }
        if let Some(row) = ui
            .data
            .profile
            .list("mch.stall.browse_failures")
            .unwrap_or_default()
            .iter()
            .find(|row| code_row(row, code))
        {
            row_notice(ui, row);
        } else {
            ui.code(code, detail);
        }
    }

    pub(super) fn stall_window_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) -> bool {
        for name in [ADVERT, SETUP, BUY] {
            let Some(window) = ui.id(name).filter(|&id| core::visible(ui.windows, id)) else {
                continue;
            };
            let focused = ui.windows.focused_target() == Some(window);
            let ok = clicked(frame, ui.control(name, "btn_ok"));
            let cancel = focused && key(frame, NamedKey::Escape)
                || clicked(
                    frame,
                    ui.control(name, if name == BUY { "btn_close" } else { "btn_cancel" }),
                );
            match name {
                ADVERT => {
                    let entry = ui.control(name, "edit_advert");
                    if cancel {
                        ui.windows.hide_immediately(window);
                        return true;
                    }
                    if let Some(entry) = entry
                        && (ok || focused && submitted(frame, entry))
                    {
                        let text = limit_title(ui.data.profile, ui.value(window, entry));
                        if !text.is_empty() {
                            self.stalls.advert = text;
                            self.stalls.advert_due = ui.now;
                            ui.windows.hide_immediately(window);
                        }
                        return true;
                    }
                }
                SETUP if ok || cancel => {
                    if !self.busy() {
                        if cancel || self.stalls.places.is_empty() {
                            self.close_own_stall(ui, true);
                        } else if let Some(entry) = ui.control(SETUP, "edit_title") {
                            let title = limit_title(ui.data.profile, ui.value(window, entry));
                            self.stalls.title.clone_from(&title);
                            ui.windows.hide_immediately(window);
                            ui.request(window, Pending::Start, |seq| Request::StallStart { seq, title });
                        }
                    }
                    return true;
                }
                BUY if ok || cancel || focused && key(frame, NamedKey::Enter) => {
                    self.close_browse(ui, true);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    pub(super) fn drop_item(
        &mut self,
        ui: &mut Ui<'_, '_>,
        name: &str,
        window: WindowId,
        (index, bag, item): (u16, Option<Place>, ItemInst),
        destination: Option<(u16, CellRole, Option<Place>)>,
        point: Option<CursorPosition>,
    ) {
        let order = match name {
            SETUP => {
                let Some(bag) = bag else { return };
                let target = destination
                    .filter(|(_, role, _)| *role == CellRole::Stall)
                    .map(|(index, _, _)| index);
                if target.is_none() && !self.in_stall_rect(ui, window, point) {
                    return;
                }
                if let Some(row) = ui
                    .data
                    .profile
                    .list("mch.stall.refusals")
                    .unwrap_or_default()
                    .iter()
                    .find(|row| item_condition(ui, row, &item))
                {
                    row_notice(ui, row);
                    return;
                }
                if ui.data.context(&item, SETUP).flagged("no_trade")
                    || !ui
                        .core
                        .copy
                        .areas(&ui.data)
                        .iter()
                        .any(|area| area.id == bag.0 && area.trade)
                {
                    if let Some(row) = add_failure(ui, &item, ItemCode::NotAllowed) {
                        row_notice(ui, row);
                    } else {
                        ui.line("items.stall.cannot", colour(ui.data.profile, "mch.notice_colour"));
                    }
                    return;
                }
                let max = ui.data.integer("stall.places", 12).min(32) as u8;
                let free =
                    |place: u8| place < max && !self.stalls.places.iter().any(|row| row.place == place);
                let Some(place) = target
                    .and_then(|index| u8::try_from(index).ok())
                    .filter(|&place| free(place))
                    .or_else(|| (0..max).find(|&place| free(place)))
                else {
                    ui.line("items.stall.full", colour(ui.data.profile, "mch.notice_colour"));
                    return;
                };
                Order {
                    count: item.count,
                    item,
                    place,
                    bag,
                    price: 0,
                    owner: None,
                }
            }
            BUY => {
                let Some((_, _, Some(bag))) = destination else {
                    return;
                };
                let Some(owner) = self.stalls.browse_owner else {
                    return;
                };
                let Some(price) = self.stalls.price(BUY, index) else {
                    return;
                };
                let Ok(place) = u8::try_from(index) else { return };
                Order {
                    count: item.count,
                    item,
                    place,
                    bag,
                    price,
                    owner: Some(owner),
                }
            }
            "mall" => {
                if destination.is_some_and(|(_, _, bag)| bag.is_some()) {
                    self.mall_purchase(ui, index);
                }
                return;
            }
            _ => return,
        };
        if order.count > 1 {
            if order.owner.is_some() && buy_destination(ui, &order).is_none() {
                return;
            }
            if let Some(entry) = ui.entry(window, false, order.count.into(), 10) {
                self.dialog = Some(Dialog::Count(order, entry));
            }
        } else {
            self.order_counted(ui, window, order);
        }
    }

    fn in_stall_rect(&self, ui: &Ui<'_, '_>, window: WindowId, cursor: Option<CursorPosition>) -> bool {
        let Some(cursor) = cursor else { return false };
        let Some(tree) = ui.windows.window(window).map(|window| &window.tree) else {
            return false;
        };
        self.grids
            .get(&window)
            .into_iter()
            .flatten()
            .filter(|slot| slot.cell.role == CellRole::Stall && tree.is_visible(slot.cell.node))
            .filter_map(|slot| tree.node(slot.cell.node).map(|node| node.rect))
            .reduce(|[l, t, r, b], [x, y, z, w]| [l.min(x), t.min(y), r.max(z), b.max(w)])
            .is_some_and(|rect| core::hit(rect, cursor))
    }

    fn order_counted(&mut self, ui: &mut Ui<'_, '_>, owner: WindowId, mut order: Order) {
        if order.owner.is_some() {
            if let Some(place) = buy_target(ui, &order) {
                order.bag = place;
                self.confirm_order(ui, owner, order);
            }
        } else if let Some(entry) = ui.entry(
            owner,
            true,
            0,
            ui.data.integer("mch.stall.price_digits", 19) as u16,
        ) {
            self.dialog = Some(Dialog::Price(order, entry));
        }
    }

    fn confirm_order(&mut self, ui: &mut Ui<'_, '_>, owner: WindowId, order: Order) {
        let id = if order.owner.is_some() {
            "items.stall.confirm_buy"
        } else {
            "items.stall.confirm_price"
        };
        let name = item_name(ui, order.item.item);
        let [item, count, price] = arguments(&name, order.count, order.price);
        let total = u128::from(order.price) * u128::from(order.count);
        let question = ui
            .data
            .text(id, &[item, count, price, ("total", Value::WideUInt(total))]);
        if let Some(window) = ui.id("stall_confirm") {
            if ui.control("stall_confirm", "text_message").is_some()
                && ui.control("stall_confirm", "btn_ok").is_some()
                && ui.control("stall_confirm", "btn_cancel").is_some()
                && let Some(question) = question
                && ui.show_child(owner, window)
            {
                ui.set_text("stall_confirm", "text_message", question);
                self.dialog = Some(Dialog::Confirm(order, Some(window)));
            }
        } else if ui.question(STALL_CONFIRM, question) {
            self.dialog = Some(Dialog::Confirm(order, None));
        }
    }

    pub(super) fn stall_dialog_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) {
        let Some(dialog) = self.dialog.take() else { return };
        let owner = |order: &Order| ui.id(if order.owner.is_some() { BUY } else { SETUP });
        let mut dialogue_again = None;
        match dialog {
            Dialog::Count(mut order, entry) => {
                if clicked(frame, Some(entry.cancel)) || key(frame, NamedKey::Escape) {
                    ui.windows.hide_immediately(entry.window);
                } else if (clicked(frame, Some(entry.ok)) || submitted(frame, entry.entry))
                    && let Ok(count) = ui.value(entry.window, entry.entry).parse::<u32>()
                    && (1..=order.item.count).contains(&count)
                    && let Some(owner) = owner(&order)
                {
                    ui.windows.hide_immediately(entry.window);
                    order.count = count;
                    self.order_counted(ui, owner, order);
                } else {
                    dialogue_again = Some(Dialog::Count(order, entry));
                }
            }
            Dialog::Price(mut order, entry) => {
                if clicked(frame, Some(entry.cancel)) || key(frame, NamedKey::Escape) {
                    ui.windows.hide_immediately(entry.window);
                } else if (clicked(frame, Some(entry.ok)) || submitted(frame, entry.entry))
                    && let Ok(price) = ui.value(entry.window, entry.entry).parse::<u64>()
                    && price <= ui.data.profile.int("stall.price_max").unwrap_or(i64::MAX) as u64
                    && let Some(owner) = owner(&order)
                {
                    ui.windows.hide_immediately(entry.window);
                    if price > 0 {
                        order.price = price;
                        self.confirm_order(ui, owner, order);
                    }
                } else {
                    dialogue_again = Some(Dialog::Price(order, entry));
                }
            }
            Dialog::Confirm(order, Some(window)) => {
                if clicked(frame, ui.control("stall_confirm", "btn_cancel")) || key(frame, NamedKey::Escape) {
                    ui.windows.hide_immediately(window);
                } else if clicked(frame, ui.control("stall_confirm", "btn_ok")) || key(frame, NamedKey::Enter)
                {
                    ui.windows.hide_immediately(window);
                    self.send_order(ui, order);
                } else {
                    dialogue_again = Some(Dialog::Confirm(order, Some(window)));
                }
            }
            other => dialogue_again = Some(other),
        }
        if let Some(dialogue) = dialogue_again {
            self.dialog = Some(dialogue);
        }
    }

    pub(super) fn send_order(&mut self, ui: &mut Ui<'_, '_>, mut order: Order) {
        if self.busy() {
            return;
        }
        if order.owner.is_some() {
            let Some(bag) = buy_target(ui, &order) else { return };
            order.bag = bag;
        }
        let Order {
            item,
            place,
            bag,
            count,
            price,
            owner,
        } = order;
        if let Some(owner) = owner {
            let Some(window) = ui
                .id(BUY)
                .filter(|_| ui.visible(BUY) && self.stalls.browse_owner == Some(owner))
            else {
                return;
            };
            if self
                .stalls
                .browse_item(place.into())
                .is_none_or(|current| current.serial != item.serial || current.count < count)
                || self.stalls.price(BUY, place.into()) != Some(price)
            {
                ui.code(ItemCode::PriceChanged, None);
                return;
            }
            let Some(total) = price.checked_mul(u64::from(count)) else {
                return;
            };
            let purchase = Purchase {
                item: item.item,
                count,
                total,
            };
            ui.request(window, Pending::Buy(purchase), |seq| Request::StallBuy {
                seq,
                owner,
                place,
                serial: item.serial,
                count,
                price,
                to: Some(core::pos(bag)),
            });
        } else {
            let Some(window) = ui.id(SETUP).filter(|_| ui.visible(SETUP)) else {
                return;
            };
            if self
                .stalls
                .staged(ui.core, bag)
                .is_none_or(|current| current.serial != item.serial || count > current.count)
                || self.stalls.places.iter().any(|row| row.place == place)
            {
                ui.code(ItemCode::Stale, None);
                return;
            }
            let serial = item.serial;
            ui.request(window, Pending::Add(item), |seq| Request::StallAdd {
                seq,
                place,
                at: core::pos(bag),
                serial,
                count,
                price,
            });
        }
    }
}

fn add_failure<'a>(ui: &Ui<'_, 'a>, item: &ItemInst, code: ItemCode) -> Option<&'a cs_profile::ProfileValue> {
    ui.data
        .profile
        .list("mch.stall.add_failures")
        .unwrap_or_default()
        .iter()
        .find(|row| code_row(row, code) && item_condition(ui, row, item))
}

fn item_condition(ui: &Ui<'_, '_>, row: &cs_profile::ProfileValue, item: &ItemInst) -> bool {
    field(row, "when")
        .and_then(string)
        .is_none_or(|when| moves::item_condition(&ui.data, &ui.data.context(item, SETUP), when))
}

fn buy_destination(ui: &Ui<'_, '_>, order: &Order) -> Option<(Place, bool, u32)> {
    let max = moves::stack_max(&ui.data, &order.item);
    let areas = ui.core.copy.areas(&ui.data);
    let area = areas
        .iter()
        .find(|area| area.id == order.bag.0 && area.kind == moves::AreaKind::Bag)?;
    let slots = &ui.core.copy.slots;
    let target = if max > 1 {
        slots
            .range((area.id, 0)..(area.id, area.size))
            .rev()
            .find(|&(&at, item)| {
                moves::can_stack(&order.item, item)
                    && item.count < max
                    && moves::accepts(&ui.data, area, at, &order.item, slots)
            })
            .map(|(&at, _)| at)
    } else {
        None
    };
    let free =
        |&at: &Place| !slots.contains_key(&at) && moves::accepts(&ui.data, area, at, &order.item, slots);
    let target = target.or_else(|| {
        std::iter::once(order.bag)
            .chain((0..area.size).map(|index| (area.id, index)))
            .find(free)
    })?;
    let room = max.saturating_sub(slots.get(&target).map_or(0, |item| item.count));
    Some((target, area.weight, room))
}

fn buy_target(ui: &mut Ui<'_, '_>, order: &Order) -> Option<Place> {
    let (target, weighted, room) = buy_destination(ui, order)?;
    if order
        .price
        .checked_mul(u64::from(order.count))
        .is_none_or(|total| total > ui.core.copy.money)
    {
        ui.code(ItemCode::NotEnoughMoney, None);
    } else if weighted && !fits_weight(ui, order.item.item, order.count) {
        ui.code(ItemCode::TooHeavy, None);
    } else if order.count > room {
        ui.code(ItemCode::StackLimit, None);
    } else {
        return Some(target);
    }
    None
}

fn title_limit(profile: &Profile) -> u16 {
    profile.int("stall.title_max").unwrap_or(64) as u16
}

fn limit_title(profile: &Profile, text: &str) -> String {
    let limit = usize::from(title_limit(profile)).min(text.len());
    text.get(..text.floor_char_boundary(limit))
        .unwrap_or_default()
        .into()
}

fn timed_notice(ui: &mut Ui<'_, '_>, id: &str, extra: &[(&str, Value<'_>)]) {
    let utc = time::OffsetDateTime::now_utc();
    let now = utc.to_offset(time::UtcOffset::local_offset_at(utc).unwrap_or(time::UtcOffset::UTC));
    let mut args = time_arguments(now).to_vec();
    args.extend_from_slice(extra);
    ui.notice(
        ui.data.text(id, &args),
        colour(ui.data.profile, "mch.stall.notice_colour"),
        false,
    );
}

fn time_arguments(now: time::OffsetDateTime) -> [(&'static str, Value<'static>); 2] {
    [
        ("hour", Value::UInt(now.hour().into())),
        ("minute", Value::UInt(now.minute().into())),
    ]
}

impl FrontRuntime {
    pub(crate) fn merchant_own_open(&self) -> bool {
        self.world_entities()
            .and_then(|store| store.own())
            .is_some_and(|own| self.is_merchant(own))
    }

    pub(crate) fn is_merchant(&self, id: EntityId) -> bool {
        self.hud
            .as_ref()
            .is_some_and(|hud| hud.items.merchants.stalls.merchant(id))
    }

    pub(crate) fn merchant_trade_notice(&mut self) {
        self.merchant_ui(|_, ui| ui.line("items.trade.cannot", ui.data.fail_colour()));
    }

    pub(crate) fn merchant_trade_refused(&self, target: Option<EntityId>) -> bool {
        self.merchant_own_open()
            || target.is_some_and(|id| self.is_merchant(id))
            || self
                .hud
                .as_ref()
                .is_some_and(|hud| hud.items.merchants.stalls.setting_up())
    }

    pub(crate) fn close_stall_before_exit(&mut self) {
        if self.merchant_own_open() {
            self.merchant_ui(|merchants, ui| merchants.close_own_stall(ui, true));
        }
    }

    pub(crate) fn merchant_movement_question(&mut self) {
        if !self.merchant_box_is_open(QUIT) {
            self.merchant_ui(|_, ui| {
                ui.question(QUIT, ui.data.text(QUIT, &[]));
            });
        }
    }

    pub(crate) fn merchant_right_press(&mut self, target: Option<EntityId>) -> bool {
        if self.merchant_own_open() {
            return true;
        }
        let Some(owner) = target.filter(|id| self.is_merchant(*id)) else {
            return false;
        };
        let can_open = self.hud.as_ref().is_some_and(|hud| {
            let merchants = &hud.items.merchants;
            !merchants.stalls.setting_up() && !merchants.busy() && merchants.stalls.browse_owner.is_none()
        });
        if can_open {
            self.hide_merchant_move_windows();
            self.merchant_ui(|merchants, ui| {
                if let Some(window) = ui.id(BUY).filter(|_| {
                    ui.control(BUY, "text_money").is_some() && ui.control(BUY, "btn_ok").is_some()
                }) {
                    merchants.stalls.browse_owner = Some(owner);
                    ui.request(window, Pending::Browse(owner), |seq| Request::StallBrowse {
                        seq,
                        owner,
                    });
                }
            });
        }
        true
    }

    fn open_stall(&mut self) {
        if self.merchant_own_open() {
            self.hide_merchant_move_windows();
            self.merchant_ui(|_, ui| {
                if let Some(chat) = ui
                    .windows
                    .named_window("chat")
                    .and_then(|id| ui.windows.window_mut(id))
                {
                    chat.tree.focus_entry(None);
                }
                if let Some(window) = ui.id(ADVERT)
                    && let Some(entry) = ui.control(ADVERT, "edit_advert")
                    && ui.control(ADVERT, "btn_ok").is_some()
                    && ui.control(ADVERT, "btn_cancel").is_some()
                {
                    ui.windows.show(window, false);
                    ui.edit(window, entry, String::new(), false, title_limit(ui.data.profile));
                }
            });
            return;
        }
        if self.merchant_blocked("mch.stall.blocked_by") {
            return;
        }
        if self
            .world_controls
            .as_ref()
            .is_some_and(|controls| controls.mover.locks.dead)
            || self.trade_active()
        {
            self.merchant_ui(|_, ui| {
                ui.line("items.stall.cannot", colour(ui.data.profile, "mch.notice_colour"))
            });
            return;
        }
        let can_open = self
            .hud
            .as_ref()
            .is_some_and(|hud| !hud.items.merchants.busy() && !hud.items.merchants.stalls.setting_up());
        if can_open {
            self.stop_for_merchant();
            self.hide_merchant_move_windows();
            self.merchant_ui(|_, ui| {
                if let Some(window) = ui.id(SETUP)
                    && ["edit_title", "btn_ok", "btn_cancel"]
                        .into_iter()
                        .all(|id| ui.control(SETUP, id).is_some())
                {
                    ui.request(window, Pending::Open, |seq| Request::StallOpen { seq });
                }
            });
        }
    }

    pub(crate) fn merchant_server_action(&mut self, action: &str) -> bool {
        match action {
            "trade" => self.trade_ask(),
            "trade_block" | "trade_allow" => {
                let block = action == "trade_block";
                self.save_hud_setting("social.refuse_trade", toml::Value::Boolean(block));
                self.merchant_ui(|_, ui| {
                    ui.line(
                        if block {
                            "items.trade.block.on"
                        } else {
                            "items.trade.block.off"
                        },
                        colour(ui.data.profile, "mch.notice_colour"),
                    );
                });
            }
            "stall" => self.open_stall(),
            "mall" => self.open_mall(None, true),
            _ => return false,
        }
        true
    }

    pub(crate) fn merchant_refuses_action(&mut self, action: Action, arg: Option<&ActionArgument>) -> bool {
        self.merchant_refuses(None, Some(action), arg)
    }

    pub(crate) fn merchant_refuses_window(&mut self, window: &str) -> bool {
        self.merchant_refuses(Some(window), None, None)
    }

    fn merchant_refuses(
        &mut self,
        window: Option<&str>,
        action: Option<Action>,
        arg: Option<&ActionArgument>,
    ) -> bool {
        if !self.merchant_own_open() {
            return false;
        }
        self.merchant_ui(|_, ui| {
            let rows = ui
                .data
                .profile
                .list("mch.stall.refused_windows")
                .unwrap_or_default();
            let row = rows.iter().find(|row| {
                if let Some(name) = field(row, "window").and_then(string) {
                    return window == Some(name);
                }
                let action_matches = field(row, "action").and_then(string).is_some_and(|name| {
                    action.is_some_and(|action| {
                        toml::Value::String(name.into()).try_into::<Action>().ok() == Some(action)
                    })
                });
                action_matches
                    && field(row, "arg").is_none_or(|value| match (value, arg) {
                        (cs_profile::ProfileValue::Str(value), Some(ActionArgument::Text(arg))) => {
                            value == arg
                        }
                        (cs_profile::ProfileValue::Int(value), Some(ActionArgument::Emote(arg))) => {
                            *value == i64::from(*arg)
                        }
                        (
                            cs_profile::ProfileValue::Record(fields),
                            Some(ActionArgument::ConfirmWindow(window)),
                        ) => {
                            fields.get("window").and_then(string) == Some(&window.window)
                                && fields.get("text").and_then(string) == Some(&window.text)
                        }
                        _ => false,
                    })
            });
            if let Some(row) = row {
                row_notice(ui, row);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }

    pub(crate) fn send_stall_advert(&mut self) {
        let suffix = self.world_player().and_then(|player| {
            let hud = self.hud.as_ref()?;
            let [x, z] = hud.coordinates(player.position);
            crate::hud::Text {
                profile: &self.content.profile,
                catalog: &self.content.strings,
                language: &self.options.language,
            }
            .optional_format("items.stall.advert_location", &[("x", x), ("z", z)])
        });
        self.merchant_ui(|merchants, ui| {
            let stalls = &mut merchants.stalls;
            if ui.own.is_some_and(|id| stalls.merchant(id))
                && stalls.advert_interval > 0.0
                && ui.now >= stalls.advert_due
                && !stalls.advert.is_empty()
            {
                let mut text = stalls.advert.clone();
                text.push_str(suffix.as_deref().unwrap_or_default());
                stalls.advert_due = ui.now + stalls.advert_interval;
                ui.effects.push(Effect::World(ClientMessage::ChatSend {
                    channel: ChatChannel::Stall,
                    to: None,
                    text,
                }));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_mch_09_local_time_arguments_are_unpadded() {
        let now = time::macros::datetime!(2026-12-04 09:05 -05:00);
        let [hour, minute] = time_arguments(now);
        assert!(matches!(hour, ("hour", Value::UInt(9))));
        assert!(matches!(minute, ("minute", Value::UInt(5))));
    }
}
